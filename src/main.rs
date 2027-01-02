#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod adblock_mgr;
mod settings_win;
mod state;
mod ui_sync;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tao::dpi::{LogicalPosition, LogicalSize, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Icon, Window, WindowBuilder};
use wry::{PageLoadEvent, Rect, WebView, WebViewBuilder};

use adblock_mgr::{AdblockManager, cosmetic_script, is_domain_whitelisted, spawn_adblock_loader};
use settings_win::{
    SettingsWindow, handle_settings_close, handle_settings_resize, open_or_focus_settings,
};
use state::{
    BrowserSettings, DEFAULT_SPLIT_RATIO, DiagnosticsInfo, ProfilePaths, SIDEBAR_COLLAPSED_WIDTH,
    SessionData, SettingsPatch, TabItem, UiStateDto, WhitelistFile, build_search_url,
    extract_domain, normalize_domains, normalize_input_with_settings,
};
use ui_sync::{
    apply_settings_patch_full, atomic_write_json, build_root_tokens_script, sync_all_views,
};

const UI_HTML: &str = include_str!("../ui/index.html");
const SESSION_SAVE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UiCommand {
    Ready,
    IntroDone,
    SettingsReady,
    OpenSettings,
    MinimizeWindow,
    ToggleMaximizeWindow,
    CloseWindow,
    DragWindow,
    ToggleSidebar,
    GoBack,
    GoForward,
    Reload,
    NewTab,
    CloseTab { id: u64 },
    SelectTab { id: u64 },
    Navigate { input: String },
    SwitchSpace { space: String },
    OpenPinned { url: String },
    ToggleSplit,
    SetSplitRatio { ratio: f64 },
    SetAdblockEnabled { enabled: bool },
    ToggleWhitelistDomain { domain: Option<String> },
    UpdateSettings { patch: SettingsPatch },
    ResetSettings,
    ClearSessionCache,
    OpenProfileFolder,
    ExportSettings,
    ImportSettings { json: String },
}

#[derive(Debug, Clone)]
pub enum UserEvent {
    UiIpc(String),
    SettingsIpc(String),
    OpenSettingsRequested,
    AdblockLoaded(Vec<u8>),
    PageNavigated { tab_id: u64, url: String },
}

struct AppState {
    paths: ProfilePaths,
    settings: BrowserSettings,
    whitelist: Vec<String>,
    active_space: String,
    active_tab_id: Option<u64>,
    secondary_tab_id: Option<u64>,
    sidebar_collapsed: bool,
    split_mode: bool,
    split_ratio: f64,
    intro_active: bool,
    next_tab_id: u64,
    tabs: Vec<TabItem>,
    adblock: AdblockManager,
    session_dirty: bool,
    last_session_save: Instant,
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            total += p.metadata().map(|m| m.len()).unwrap_or(0);
        } else if p.is_dir() {
            total += dir_size_bytes(&p);
        }
    }
    total
}

fn apply_runtime_env(settings: &BrowserSettings) {
    let mut args: Vec<String> = Vec::new();
    if !settings.hardware_acceleration {
        args.push("--disable-gpu".to_string());
        args.push("--disable-gpu-compositing".to_string());
    }
    if !settings.gpu_flags.trim().is_empty() {
        args.push(settings.gpu_flags.trim().to_string());
    }
    if !args.is_empty() {
        let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
        let merged = if existing.is_empty() {
            args.join(" ")
        } else {
            format!("{existing} {}", args.join(" "))
        };
        unsafe {
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", merged);
        }
    }

    match settings.proxy_mode.as_str() {
        "direct" => unsafe {
            std::env::set_var("HTTP_PROXY", "");
            std::env::set_var("HTTPS_PROXY", "");
        },
        "manual" if !settings.proxy_url.trim().is_empty() => {
            let p = settings.proxy_url.trim();
            unsafe {
                std::env::set_var("HTTP_PROXY", p);
                std::env::set_var("HTTPS_PROXY", p);
            }
        }
        _ => {}
    }
}

impl AppState {
    fn load() -> Self {
        let paths = ProfilePaths::resolve();

        let settings: BrowserSettings = fs::read_to_string(&paths.settings)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let whitelist: Vec<String> = fs::read_to_string(&paths.whitelist)
            .ok()
            .and_then(|s| serde_json::from_str::<WhitelistFile>(&s).ok())
            .map(|w| normalize_domains(w.domains))
            .unwrap_or_default();

        let adblock = AdblockManager::load_cached(&paths.engine_bin);
        let default_space = settings
            .spaces
            .first()
            .cloned()
            .unwrap_or_else(|| "Дом".to_string());

        let mut state = Self {
            paths,
            settings: settings.clone(),
            whitelist,
            active_space: default_space,
            active_tab_id: None,
            secondary_tab_id: None,
            sidebar_collapsed: settings.default_sidebar_collapsed,
            split_mode: false,
            split_ratio: settings.default_split_ratio.clamp(0.2, 0.8),
            intro_active: settings.show_intro,
            next_tab_id: 1,
            tabs: Vec::new(),
            adblock,
            session_dirty: false,
            last_session_save: Instant::now(),
        };

        if settings.restore_session {
            if let Ok(raw) = fs::read_to_string(&state.paths.session) {
                if let Ok(sess) = serde_json::from_str::<SessionData>(&raw) {
                    if !sess.tabs.is_empty() {
                        state.active_space = if sess.active_space.is_empty() {
                            state
                                .settings
                                .spaces
                                .first()
                                .cloned()
                                .unwrap_or_else(|| "Дом".to_string())
                        } else {
                            sess.active_space
                        };
                        state.tabs = sess.tabs;
                        state.active_tab_id = sess.active_tab_id;
                        state.secondary_tab_id = sess.secondary_tab_id;
                        state.sidebar_collapsed = sess.sidebar_collapsed;
                        state.split_mode = sess.split_mode;
                        state.split_ratio = sess.split_ratio.clamp(0.2, 0.8);
                        state.next_tab_id = sess.next_tab_id.max(
                            state.tabs.iter().map(|t| t.id).max().unwrap_or(0) + 1,
                        );
                    }
                }
            }
        }

        if state.tabs.is_empty() {
            let home = if state.settings.home_url.trim().is_empty() {
                "oxion://home".to_string()
            } else {
                state.settings.home_url.clone()
            };
            let id = state.alloc_tab_id();
            let space = state.active_space.clone();
            state.tabs.push(TabItem {
                id,
                space,
                url: home.clone(),
                domain: extract_domain(&home),
                pinned: false,
            });
            state.active_tab_id = Some(id);
        }

        state
    }

    fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    fn active_tab(&self) -> Option<&TabItem> {
        self.active_tab_id
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .or_else(|| self.tabs.iter().find(|t| t.space == self.active_space))
    }

    fn mark_session_dirty(&mut self) {
        self.session_dirty = true;
    }

    fn flush_session_if_due(&mut self, force: bool) {
        if !self.session_dirty {
            return;
        }
        if force || self.last_session_save.elapsed() >= SESSION_SAVE_INTERVAL {
            self.save_session();
            self.session_dirty = false;
            self.last_session_save = Instant::now();
        }
    }

    fn save_settings(&self) {
        atomic_write_json(&self.paths.settings, &self.settings);
    }

    fn save_whitelist(&self) {
        let wf = WhitelistFile {
            domains: self.whitelist.clone(),
        };
        atomic_write_json(&self.paths.whitelist, &wf);
    }

    fn save_session(&self) {
        let sess = SessionData {
            active_space: self.active_space.clone(),
            active_tab_id: self.active_tab_id,
            secondary_tab_id: self.secondary_tab_id,
            sidebar_collapsed: self.sidebar_collapsed,
            split_mode: self.split_mode,
            split_ratio: if self.split_ratio == 0.0 {
                DEFAULT_SPLIT_RATIO
            } else {
                self.split_ratio
            },
            next_tab_id: self.next_tab_id,
            tabs: self.tabs.clone(),
        };
        atomic_write_json(&self.paths.session, &sess);
    }

    fn to_dto(&self) -> UiStateDto {
        let active_domain = self
            .active_tab()
            .map(|t| t.domain.clone())
            .filter(|d| !d.is_empty());
        let active_domain_whitelisted = active_domain
            .as_deref()
            .map(|d| is_domain_whitelisted(&self.whitelist, d))
            .unwrap_or(false);
        let sidebar_width = if self.sidebar_collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            self.settings.sidebar_width.clamp(180.0, 420.0)
        };

        let proxy_active =
            if self.settings.proxy_mode == "manual" && !self.settings.proxy_url.trim().is_empty() {
                format!("manual ({})", self.settings.proxy_url.trim())
            } else {
                self.settings.proxy_mode.clone()
            };

        UiStateDto {
            profile_dir: self.paths.dir.to_string_lossy().to_string(),
            active_space: self.active_space.clone(),
            active_tab_id: self.active_tab_id,
            secondary_tab_id: self.secondary_tab_id,
            sidebar_collapsed: self.sidebar_collapsed,
            sidebar_width,
            split_mode: self.split_mode,
            split_ratio: self.split_ratio,
            adblock_enabled: self.settings.adblock_enabled,
            adblock_ready: self.adblock.ready,
            active_domain,
            active_domain_whitelisted,
            whitelist: self.whitelist.clone(),
            settings: self.settings.clone(),
            tabs: self.tabs.clone(),
            diagnostics: DiagnosticsInfo {
                cache_bytes: dir_size_bytes(&self.paths.dir),
                os_arch: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
                proxy_active,
                gpu_mode: if self.settings.hardware_acceleration {
                    "GPU accel".to_string()
                } else {
                    "Software / GPU off".to_string()
                },
            },
        }
    }
}

fn theme_colors(theme: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match theme {
        "midnight" => ("#05070c", "#0b1020", "#e2e8f0", "#38bdf8"),
        "slate" => ("#0f172a", "#1e293b", "#e2e8f0", "#22d3ee"),
        "neon_pulse" => ("#070913", "#0d1226", "#eef2ff", "#00f0ff"),
        "emerald_grid" => ("#060d0b", "#0b1915", "#ecfdf5", "#34d399"),
        "amber_forge" => ("#0d0a06", "#1b140c", "#fffbeb", "#fbbf24"),
        _ => ("#090b10", "#10141f", "#e2e8f0", "#06b6d4"),
    }
}

fn build_home_html(settings: &BrowserSettings, space: &str, adblock_on: bool) -> String {
    let (bg, panel, fg, accent2) = theme_colors(&settings.theme);
    let accent = &settings.accent_color;
    let radius = settings.corner_radius;
    let engine_label = match settings.search_engine.as_str() {
        "google" => "Google",
        "yandex" => "Яндекс",
        "startpage" => "Startpage",
        "custom" => "Custom",
        _ => "DuckDuckGo",
    };
    let sample_search = build_search_url(settings, "REPLACE_ME");
    let sample_js = serde_json::to_string(&sample_search)
        .unwrap_or_else(|_| "\"https://duckduckgo.com/?q=REPLACE_ME\"".to_string());
    let ad_status = if adblock_on {
        "AdBlock ON"
    } else {
        "AdBlock OFF"
    };

    format!(
        r##"<!doctype html>
<html lang="ru">
<head>
  <meta charset="utf-8" />
  <title>Oxion — Домашняя</title>
  <style>
    :root {{ --bg:{bg}; --panel:{panel}; --fg:{fg}; --accent:{accent}; --accent2:{accent2}; --radius:{radius}px; }}
    *, *::before, *::after {{ box-sizing:border-box; }}
    body {{
      margin:0; min-height:100vh; display:flex; flex-direction:column; align-items:center; justify-content:center;
      gap:24px; padding:32px; color:var(--fg); font-family:Inter,Segoe UI,system-ui,sans-serif;
      background:
        radial-gradient(circle at 50% 25%, color-mix(in srgb, var(--accent) 22%, transparent), transparent 55%),
        linear-gradient(to right, color-mix(in srgb, var(--accent) 8%, transparent) 1px, transparent 1px),
        linear-gradient(to bottom, color-mix(in srgb, var(--accent2) 8%, transparent) 1px, transparent 1px),
        var(--bg);
      background-size:auto,36px 36px,36px 36px,auto;
      transition: background 0.28s ease, color 0.22s ease;
    }}
    .brand {{ font-size:42px; font-weight:800; letter-spacing:0.26em; text-indent:0.26em; text-shadow:0 0 28px color-mix(in srgb, var(--accent) 60%, transparent); }}
    .meta {{ display:flex; gap:10px; font-size:12px; color:var(--accent2); letter-spacing:0.08em; text-transform:uppercase; }}
    .meta span {{ padding:4px 10px; border-radius:999px; border:1px solid color-mix(in srgb, var(--accent2) 35%, transparent); background:color-mix(in srgb, var(--panel) 85%, transparent); }}
    form {{ width:min(620px, 100%); display:flex; gap:10px; }}
    input {{
      flex:1; padding:14px 18px; border-radius:var(--radius); border:1px solid color-mix(in srgb, var(--accent2) 35%, transparent);
      background:var(--panel); color:var(--fg); font-size:15px; outline:none;
    }}
    input:focus {{ border-color:var(--accent2); box-shadow:0 0 0 3px color-mix(in srgb, var(--accent2) 20%, transparent); }}
    button {{
      padding:14px 20px; border-radius:var(--radius); border:1px solid var(--accent);
      background:color-mix(in srgb, var(--accent) 28%, var(--panel)); color:var(--fg); font-weight:600; cursor:pointer;
    }}
    .grid {{ width:min(620px, 100%); display:grid; grid-template-columns:repeat(4,1fr); gap:10px; }}
    .tile {{
      display:block; text-decoration:none; color:var(--fg); background:var(--panel);
      border:1px solid rgba(148,163,184,0.18); border-radius:var(--radius); padding:14px; text-align:center; font-size:13px;
    }}
    .tile:hover {{ border-color:var(--accent2); }}
  </style>
</head>
<body>
  <div class="brand">OXION</div>
  <div class="meta"><span>{space}</span><span>{engine_label}</span><span>{ad_status}</span></div>
  <form id="sf">
    <input id="q" type="text" placeholder="Поиск в {engine_label} или адрес..." autocomplete="off" />
    <button type="submit">Найти</button>
  </form>
  <div class="grid">
    <a class="tile" href="https://github.com">GitHub</a>
    <a class="tile" href="https://www.youtube.com">YouTube</a>
    <a class="tile" href="https://doc.rust-lang.org">Rust Docs</a>
    <a class="tile" href="https://www.google.com">Google</a>
  </div>
  <script>
    const tpl = {sample_js};
    const qInput = document.getElementById('q');
    qInput?.addEventListener('mousedown', () => {{ window.focus(); qInput.focus(); }});
    document.getElementById('sf').onsubmit = (e) => {{
      e.preventDefault();
      const raw = qInput.value.trim();
      if (!raw) return;
      if (/^https?:\/\//i.test(raw)) location.href = raw;
      else if (/^[^\s]+\.[^\s]+$/.test(raw)) location.href = 'https://' + raw;
      else location.href = tpl.replace('REPLACE_ME', encodeURIComponent(raw));
    }};
    window.applyOxionHomeTheme = (cfg) => {{
      if (!cfg) return;
      const root = document.documentElement;
      if (cfg.bg) root.style.setProperty('--bg', cfg.bg);
      if (cfg.panel) root.style.setProperty('--panel', cfg.panel);
      if (cfg.fg) root.style.setProperty('--fg', cfg.fg);
      if (cfg.accent) root.style.setProperty('--accent', cfg.accent);
      if (cfg.accent2) root.style.setProperty('--accent2', cfg.accent2);
      if (typeof cfg.radius === 'number') root.style.setProperty('--radius', cfg.radius + 'px');
      const spans = document.querySelectorAll('.meta span');
      if (spans[0] && cfg.space) spans[0].textContent = cfg.space;
      if (spans[2] && cfg.adStatus) spans[2].textContent = cfg.adStatus;
    }};
    if (window.__OXION_HOME_CFG__) {{
      window.applyOxionHomeTheme(window.__OXION_HOME_CFG__);
    }}
  </script>
</body>
</html>"##
    )
}

pub(crate) fn ensure_home_file(
    paths: &ProfilePaths,
    settings: &BrowserSettings,
    space: &str,
    adblock_on: bool,
) -> String {
    let home_path = paths.dir.join("home.html");
    let html = build_home_html(settings, space, adblock_on);
    let _ = fs::write(&home_path, html);
    let normalized = home_path.to_string_lossy().replace('\\', "/");
    format!("file:///{normalized}")
}

pub(crate) fn is_internal_home_url(paths: &ProfilePaths, url: &str) -> bool {
    let home_path = paths.dir.join("home.html");
    let normalized = home_path.to_string_lossy().replace('\\', "/").to_lowercase();
    let lower = url.to_lowercase();
    url.starts_with("oxion://") || lower.contains(&normalized) || lower.ends_with("/oxion/home.html")
}

fn resolve_nav_url(state: &AppState, raw: &str) -> String {
    if is_internal_home_url(&state.paths, raw) {
        ensure_home_file(
            &state.paths,
            &state.settings,
            &state.active_space,
            state.settings.adblock_enabled,
        )
    } else {
        raw.to_string()
    }
}

fn build_fallback_icon() -> Option<Icon> {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let is_ring = x < 3 || y < 3 || x >= size - 3 || y >= size - 3;
            let (r, g, b) = if is_ring {
                (6, 182, 212)
            } else {
                (99, 102, 241)
            };
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    Icon::from_rgba(rgba, size, size).ok()
}

pub(crate) fn privacy_script(send_dnt: bool, block_trackers: bool) -> String {
    let dnt_val = if send_dnt { "\"1\"" } else { "null" };
    let gpc_val = if send_dnt { "true" } else { "false" };
    let block_flag = if block_trackers { "true" } else { "false" };
    format!(
        r#"
        (() => {{
          if (window.__oxionPrivacyInstalled) return;
          window.__oxionPrivacyInstalled = true;
          try {{
            Object.defineProperty(navigator, 'doNotTrack', {{ get: () => {dnt_val} }});
            Object.defineProperty(navigator, 'globalPrivacyControl', {{ get: () => {gpc_val} }});
          }} catch (_) {{}}
          if ({block_flag}) {{
            const origSendBeacon = navigator.sendBeacon?.bind(navigator);
            if (origSendBeacon) {{
              navigator.sendBeacon = (url, data) => {{
                if (typeof url === 'string' && /(analytics|telemetry|pixel|collect|beacon)/i.test(url)) {{
                  return false;
                }}
                return origSendBeacon(url, data);
              }};
            }}
          }}
        }})();
        "#
    )
}

pub(crate) fn page_theme_script(theme: &str, accent: &str) -> String {
    let (bg, fg) = match theme {
        "midnight" => ("#05070c", "#e2e8f0"),
        "slate" => ("#0f172a", "#e2e8f0"),
        "neon_pulse" => ("#070913", "#eef2ff"),
        "emerald_grid" => ("#060d0b", "#ecfdf5"),
        "amber_forge" => ("#0d0a06", "#fffbeb"),
        _ => ("#090b10", "#e2e8f0"),
    };
    let safe_accent =
        serde_json::to_string(accent).unwrap_or_else(|_| "\"#6366f1\"".to_string());
    format!(
        r#"
        (() => {{
          let el = document.getElementById('__oxion_theme_style');
          if (!el) {{
            el = document.createElement('style');
            el.id = '__oxion_theme_style';
            (document.head || document.documentElement).appendChild(el);
          }}
          el.textContent = `:root {{ --oxion-bg: {bg}; --oxion-fg: {fg}; --oxion-accent: {safe_accent}; color-scheme: dark; }} ::selection {{ background: {safe_accent}; color: #fff; }}`;
        }})();
        "#
    )
}

fn layout_webview(webview: &WebView, x: f64, y: f64, width: f64, height: f64) {
    let _ = webview.set_bounds(Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(width.max(1.0), height.max(1.0)).into(),
    });
}

fn update_layout(
    window: &Window,
    state: &AppState,
    ui_webview: &WebView,
    primary_webview: &WebView,
    secondary_webview: &mut Option<WebView>,
    shared_state: &Arc<Mutex<AppState>>,
) {
    let size: PhysicalSize<u32> = window.inner_size();
    let scale = window.scale_factor();
    let logical: LogicalSize<f64> = size.to_logical(scale);

    let max_sidebar = (logical.width - 120.0).max(SIDEBAR_COLLAPSED_WIDTH);
    let sidebar_w = if state.sidebar_collapsed {
        SIDEBAR_COLLAPSED_WIDTH
    } else {
        state.settings.sidebar_width.clamp(180.0, 420.0)
    }
    .min(max_sidebar);

    if state.intro_active {
        layout_webview(
            ui_webview,
            0.0,
            0.0,
            logical.width.max(1.0),
            logical.height.max(1.0),
        );
        layout_webview(primary_webview, logical.width, 0.0, 1.0, 1.0);
        if let Some(sec) = secondary_webview.as_ref() {
            layout_webview(sec, logical.width, 0.0, 1.0, 1.0);
        }
        let _ = ui_webview.evaluate_script("window.dispatchEvent(new Event('resize'));");
        return;
    }

    layout_webview(ui_webview, 0.0, 0.0, sidebar_w, logical.height.max(1.0));

    let content_x = sidebar_w;
    let content_w = (logical.width - sidebar_w).max(1.0);

    if state.split_mode {
        let left_w = (content_w * state.split_ratio.clamp(0.2, 0.8)).max(120.0);
        let right_w = (content_w - left_w).max(120.0);
        layout_webview(primary_webview, content_x, 0.0, left_w, logical.height.max(1.0));

        if secondary_webview.is_none() {
            let raw_url = state
                .secondary_tab_id
                .and_then(|id| state.tabs.iter().find(|t| t.id == id))
                .map(|t| t.url.clone())
                .unwrap_or_else(|| state.settings.home_url.clone());
            let url = resolve_nav_url(state, &raw_url);

            let shared_cb = Arc::clone(shared_state);
            let block_popups = state.settings.block_popups;
            let wv = WebViewBuilder::new()
                .with_url(&url)
                .with_navigation_handler(move |target_url: String| {
                    if target_url.starts_with("about:")
                        || target_url.starts_with("blob:")
                        || target_url.starts_with("data:")
                    {
                        return true;
                    }
                    let (enabled, whitelist, allow_internal, adblock_ready) = {
                        let guard = shared_cb.lock().unwrap();
                        (
                            guard.settings.adblock_enabled,
                            guard.whitelist.clone(),
                            is_internal_home_url(&guard.paths, &target_url),
                            guard.adblock.ready,
                        )
                    };
                    if allow_internal || !enabled || !adblock_ready {
                        return true;
                    }
                    let guard = shared_cb.lock().unwrap();
                    guard.adblock.should_allow(enabled, &whitelist, &target_url)
                })
                .with_new_window_req_handler(move |_url: String| !block_popups)
                .build_as_child(window);
            if let Ok(wv) = wv {
                let _ = wv.evaluate_script(&page_theme_script(
                    &state.settings.theme,
                    &state.settings.accent_color,
                ));
                *secondary_webview = Some(wv);
            }
        }
        if let Some(sec) = secondary_webview.as_ref() {
            layout_webview(
                sec,
                content_x + left_w,
                0.0,
                right_w,
                logical.height.max(1.0),
            );
        }
    } else {
        *secondary_webview = None;
        layout_webview(
            primary_webview,
            content_x,
            0.0,
            content_w,
            logical.height.max(1.0),
        );
    }

    let _ = ui_webview.evaluate_script("window.dispatchEvent(new Event('resize'));");
    let _ = primary_webview.evaluate_script("window.dispatchEvent(new Event('resize'));");
}

fn push_all(
    state: &AppState,
    ui_webview: &WebView,
    primary_webview: &WebView,
    secondary_webview: &Option<WebView>,
    settings_win: &Option<SettingsWindow>,
) {
    let dto = state.to_dto();
    let current_url = state.active_tab().map(|t| t.url.as_str());
    sync_all_views(
        &state.paths,
        &state.settings,
        &state.active_space,
        state.sidebar_collapsed,
        &dto,
        ui_webview,
        primary_webview,
        secondary_webview,
        settings_win,
        current_url,
    );
}

fn main() {
    let initial_state = AppState::load();
    apply_runtime_env(&initial_state.settings);

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy: EventLoopProxy<UserEvent> = event_loop.create_proxy();

    let mut builder = WindowBuilder::new()
        .with_title("Oxion")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        .with_min_inner_size(LogicalSize::new(720.0, 480.0));

    if let Some(icon) = build_fallback_icon() {
        builder = builder.with_window_icon(Some(icon));
    }

    let main_window = builder.build(&event_loop).expect("main window");
    let main_window_id = main_window.id();

    let initial_raw_url = initial_state
        .active_tab()
        .map(|t| t.url.clone())
        .unwrap_or_else(|| initial_state.settings.home_url.clone());
    let initial_url = resolve_nav_url(&initial_state, &initial_raw_url);
    let init_show_intro = initial_state.settings.show_intro;
    let init_intro_style = serde_json::to_string(&initial_state.settings.intro_style)
        .unwrap_or_else(|_| "\"cyber_scan\"".to_string());
    let init_tokens = build_root_tokens_script(
        &initial_state.settings,
        initial_state.sidebar_collapsed,
    );

    let shared_state = Arc::new(Mutex::new(initial_state));

    let ui_webview = {
        let proxy_ipc = proxy.clone();
        let init_script = format!(
            "window.__OXION_INITIAL_INTRO__ = {{ show: {init_show_intro}, style: {init_intro_style} }};\n{init_tokens}"
        );
        WebViewBuilder::new()
            .with_html(UI_HTML)
            .with_initialization_script(&init_script)
            .with_ipc_handler(move |msg| {
                let _ = proxy_ipc.send_event(UserEvent::UiIpc(msg.body().to_string()));
            })
            .build_as_child(&main_window)
            .expect("ui webview")
    };

    let primary_webview = {
        let shared_nav = Arc::clone(&shared_state);
        let shared_load = Arc::clone(&shared_state);
        let proxy_nav = proxy.clone();
        let block_popups = shared_state.lock().unwrap().settings.block_popups;
        WebViewBuilder::new()
            .with_url(&initial_url)
            .with_navigation_handler(move |target_url: String| {
                if target_url.starts_with("about:")
                    || target_url.starts_with("blob:")
                    || target_url.starts_with("data:")
                {
                    return true;
                }
                let (enabled, whitelist, allow_internal, adblock_ready) = {
                    let guard = shared_nav.lock().unwrap();
                    (
                        guard.settings.adblock_enabled,
                        guard.whitelist.clone(),
                        is_internal_home_url(&guard.paths, &target_url),
                        guard.adblock.ready,
                    )
                };
                if allow_internal || !enabled || !adblock_ready {
                    return true;
                }
                let guard = shared_nav.lock().unwrap();
                guard.adblock.should_allow(enabled, &whitelist, &target_url)
            })
            .with_new_window_req_handler(move |_url: String| !block_popups)
            .with_on_page_load_handler(move |event, url: String| {
                if matches!(event, PageLoadEvent::Finished) {
                    let tab_id = shared_load.lock().unwrap().active_tab_id.unwrap_or(1);
                    let _ = proxy_nav.send_event(UserEvent::PageNavigated { tab_id, url });
                }
            })
            .build_as_child(&main_window)
            .expect("primary webview")
    };

    let mut secondary_webview: Option<WebView> = None;
    let mut settings_win: Option<SettingsWindow> = None;

    {
        let guard = shared_state.lock().unwrap();
        update_layout(
            &main_window,
            &guard,
            &ui_webview,
            &primary_webview,
            &mut secondary_webview,
            &shared_state,
        );
        push_all(
            &guard,
            &ui_webview,
            &primary_webview,
            &secondary_webview,
            &settings_win,
        );
        spawn_adblock_loader(proxy.clone(), guard.paths.engine_bin.clone());
    }

    event_loop.run(
        move |event, event_loop_target: &EventLoopWindowTarget<UserEvent>, control_flow| {
            *control_flow = ControlFlow::Wait;

            match event {
                Event::WindowEvent {
                    window_id,
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    if handle_settings_close(&mut settings_win, window_id) {
                        return;
                    }
                    if window_id == main_window_id {
                        let mut guard = shared_state.lock().unwrap();
                        if guard.settings.clear_cache_on_exit {
                            let _ = fs::remove_file(&guard.paths.session);
                            let _ = fs::remove_file(&guard.paths.engine_bin);
                        } else {
                            guard.save_session();
                            guard.session_dirty = false;
                        }
                        guard.save_settings();
                        guard.save_whitelist();
                        *control_flow = ControlFlow::Exit;
                    }
                }

                Event::WindowEvent {
                    window_id,
                    event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                    ..
                } => {
                    handle_settings_resize(&settings_win, window_id);
                    if window_id == main_window_id {
                        let guard = shared_state.lock().unwrap();
                        update_layout(
                            &main_window,
                            &guard,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                    }
                }

                Event::UserEvent(UserEvent::OpenSettingsRequested) => {
                    let (json, tokens) = {
                        let guard = shared_state.lock().unwrap();
                        (
                            serde_json::to_string(&guard.to_dto()).unwrap_or_default(),
                            build_root_tokens_script(&guard.settings, guard.sidebar_collapsed),
                        )
                    };
                    open_or_focus_settings(
                        event_loop_target,
                        proxy.clone(),
                        &mut settings_win,
                        &json,
                    );
                    if let Some(sw) = settings_win.as_ref() {
                        let _ = sw.webview.evaluate_script(&tokens);
                    }
                }

                Event::UserEvent(UserEvent::AdblockLoaded(bytes)) => {
                    let snapshot = {
                        let mut g = shared_state.lock().unwrap();
                        g.adblock.load_bytes(&bytes);
                        (
                            g.paths.clone(),
                            g.settings.clone(),
                            g.active_space.clone(),
                            g.sidebar_collapsed,
                            g.to_dto(),
                            g.active_tab().map(|t| t.url.clone()),
                        )
                    };
                    sync_all_views(
                        &snapshot.0,
                        &snapshot.1,
                        &snapshot.2,
                        snapshot.3,
                        &snapshot.4,
                        &ui_webview,
                        &primary_webview,
                        &secondary_webview,
                        &settings_win,
                        snapshot.5.as_deref(),
                    );
                }

                Event::UserEvent(UserEvent::PageNavigated { tab_id, url }) => {
                    let snapshot = {
                        let mut g = shared_state.lock().unwrap();
                        let display_url = if is_internal_home_url(&g.paths, &url) {
                            "oxion://home".to_string()
                        } else {
                            url.clone()
                        };
                        if let Some(tab) = g.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.url = display_url.clone();
                            tab.domain = extract_domain(&display_url);
                        }
                        g.mark_session_dirty();
                        g.flush_session_if_due(false);
                        (
                            g.paths.clone(),
                            g.settings.clone(),
                            g.active_space.clone(),
                            g.sidebar_collapsed,
                            g.to_dto(),
                            g.active_tab().map(|t| t.url.clone()),
                        )
                    };
                    sync_all_views(
                  &snapshot.0,
               &snapshot.1,
           &snapshot.2,
      snapshot.3,
                    &snapshot.4,
                        &ui_webview,
                        &primary_webview,
                        &secondary_webview,
                        &settings_win,
           snapshot.5.as_deref(),
                    );
                }

                Event::UserEvent(UserEvent::UiIpc(raw))
                | Event::UserEvent(UserEvent::SettingsIpc(raw)) => {
                    let Ok(cmd) = serde_json::from_str::<UiCommand>(&raw) else {
                        eprintln!("[oxion] bad ipc cmd: {raw}");
                        return;
                    };

                    let mut need_layout = false;
                    let mut need_sync = true;
                    let mut need_save_settings = false;
                    let mut need_save_whitelist = false;
                    let mut force_save_session = false;

                    let mut nav_target: Option<String> = None;
                    let mut open_settings_now = false;
                    let mut reload_primary = false;
                    let mut reload_secondary = false;
                    let mut spin_reload = false;
                    let mut trigger_cfg_anim = false;
                    let mut clear_cache_now = false;
                    let mut export_now = false;
                    let mut open_folder_now = false;
                    let mut apply_theme_script: Option<String> = None;
                    let mut js_action: Option<&'static str> = None;

                    let mut snapshot: Option<(
                        ProfilePaths,
                        BrowserSettings,
                        String,
                        bool,
                        UiStateDto,
                        Option<String>,
                    )> = None;

                    {
                        let mut guard = shared_state.lock().unwrap();
                        match cmd {
                            UiCommand::Ready | UiCommand::SettingsReady => {}
                            UiCommand::IntroDone => {
                                guard.intro_active = false;
                                need_layout = true;
                            }
                            UiCommand::OpenSettings => {
                                trigger_cfg_anim = true;
                                open_settings_now = true;
                                need_sync = false;
                            }
                            UiCommand::MinimizeWindow => {
                                main_window.set_minimized(true);
                                need_sync = false;
                            }
                            UiCommand::ToggleMaximizeWindow => {
                                main_window.set_maximized(!main_window.is_maximized());
                                need_layout = true;
                                need_sync = false;
                            }
                            UiCommand::CloseWindow => {
                                if guard.settings.clear_cache_on_exit {
                                    let _ = fs::remove_file(&guard.paths.session);
                                    let _ = fs::remove_file(&guard.paths.engine_bin);
                                } else {
                                    guard.save_session();
                                    guard.session_dirty = false;
                                }
                                guard.save_settings();
                                guard.save_whitelist();
                                *control_flow = ControlFlow::Exit;
                                return;
                            }
                            UiCommand::DragWindow => {
                                let _ = main_window.drag_window();
                                need_sync = false;
                            }
                            UiCommand::ToggleSidebar => {
                                guard.sidebar_collapsed = !guard.sidebar_collapsed;
                                guard.mark_session_dirty();
                                need_layout = true;
                            }
                            UiCommand::GoBack => {
                                js_action = Some("history.back()");
                                need_sync = false;
                            }
                            UiCommand::GoForward => {
                                js_action = Some("history.forward()");
                                need_sync = false;
                            }
                            UiCommand::Reload => {
                                spin_reload = true;
                                reload_primary = true;
                                if guard.split_mode {
                                    reload_secondary = true;
                                }
                                need_sync = false;
                            }
                            UiCommand::NewTab => {
                                let id = guard.alloc_tab_id();
                                let space = guard.active_space.clone();
                                let home = if guard.settings.home_url.trim().is_empty() {
                                    "oxion://home".to_string()
                                } else {
                                    guard.settings.home_url.clone()
                                };
                                guard.tabs.push(TabItem {
                                    id,
                                    space,
                                    url: home.clone(),
                                    domain: extract_domain(&home),
                                    pinned: false,
                                });
                                guard.active_tab_id = Some(id);
                                guard.mark_session_dirty();
                                nav_target = Some(resolve_nav_url(&guard, &home));
                            }
                            UiCommand::CloseTab { id } => {
                                let closed_space = guard
                                    .tabs
                                    .iter()
                                    .find(|t| t.id == id)
                                    .map(|t| t.space.clone())
                                    .unwrap_or_else(|| guard.active_space.clone());
                                guard.tabs.retain(|t| t.id != id);

                                if guard.tabs.iter().all(|t| t.space != closed_space) {
                                    let new_id = guard.alloc_tab_id();
                                    let home = if guard.settings.home_url.trim().is_empty() {
                                        "oxion://home".to_string()
                                    } else {
                                        guard.settings.home_url.clone()
                                    };
                                    guard.tabs.push(TabItem {
                                        id: new_id,
                                        space: closed_space.clone(),
                                        url: home.clone(),
                                        domain: extract_domain(&home),
                                        pinned: false,
                                    });
                                }

                                if guard.active_tab_id == Some(id) {
                                    guard.active_tab_id = guard
                                        .tabs
                                        .iter()
                                        .find(|t| t.space == guard.active_space)
                                        .or_else(|| guard.tabs.first())
                                        .map(|t| t.id);
                                    if let Some(url) = guard.active_tab().map(|t| t.url.clone()) {
                                        nav_target = Some(resolve_nav_url(&guard, &url));
                                    }
                                }
                                if guard.secondary_tab_id == Some(id) {
                                    guard.secondary_tab_id = None;
                                }
                                guard.mark_session_dirty();
                            }
                            UiCommand::SelectTab { id } => {
                                let prev_id = guard.active_tab_id;
                                guard.active_tab_id = Some(id);
                                if prev_id != Some(id) {
                                    guard.mark_session_dirty();
                                    if let Some(url) = guard.active_tab().map(|t| t.url.clone()) {
                                        nav_target = Some(resolve_nav_url(&guard, &url));
                                    }
                                }
                            }
                            UiCommand::Navigate { input } => {
                                let normalized =
                                    normalize_input_with_settings(&guard.settings, &input);
                                let domain = extract_domain(&normalized);
                                if let Some(active_id) = guard.active_tab_id {
                                    if let Some(tab) =
                                        guard.tabs.iter_mut().find(|t| t.id == active_id)
                                    {
                                        tab.url = normalized.clone();
                                        tab.domain = domain;
                                    }
                                }
                                guard.mark_session_dirty();
                                nav_target = Some(resolve_nav_url(&guard, &normalized));
                            }
                            UiCommand::SwitchSpace { space } => {
                                guard.active_space = space.clone();
                                guard.active_tab_id = guard
                                    .tabs
                                    .iter()
                                    .find(|t| t.space == space)
                                    .map(|t| t.id);
                                if guard.active_tab_id.is_none() {
                                    let id = guard.alloc_tab_id();
                                    let home = if guard.settings.home_url.trim().is_empty() {
                                        "oxion://home".to_string()
                                    } else {
                                        guard.settings.home_url.clone()
                                    };
                                    guard.tabs.push(TabItem {
                                        id,
                                        space: space.clone(),
                                        url: home.clone(),
                                        domain: extract_domain(&home),
                                        pinned: false,
                                    });
                                    guard.active_tab_id = Some(id);
                                }
                                guard.mark_session_dirty();
                                if let Some(url) = guard.active_tab().map(|t| t.url.clone()) {
                                    nav_target = Some(resolve_nav_url(&guard, &url));
                                }
                            }
                            UiCommand::OpenPinned { url } => {
                                let domain = extract_domain(&url);
                                if let Some(active_id) = guard.active_tab_id {
                                    if let Some(tab) =
                                        guard.tabs.iter_mut().find(|t| t.id == active_id)
                                    {
                                        tab.url = url.clone();
                                        tab.domain = domain;
                                    }
                                }
                                guard.mark_session_dirty();
                                nav_target = Some(resolve_nav_url(&guard, &url));
                            }
                            UiCommand::ToggleSplit => {
                                guard.split_mode = !guard.split_mode;
                                if guard.split_mode && guard.secondary_tab_id.is_none() {
                                    guard.secondary_tab_id = guard.active_tab_id;
                                }
                                guard.mark_session_dirty();
                                need_layout = true;
                            }
                            UiCommand::SetSplitRatio { ratio } => {
                                guard.split_ratio = ratio.clamp(0.2, 0.8);
                                guard.mark_session_dirty();
                                need_layout = true;
                            }
                            UiCommand::SetAdblockEnabled { enabled } => {
                                guard.settings.adblock_enabled = enabled;
                                need_save_settings = true;
                            }
                            UiCommand::ToggleWhitelistDomain { domain } => {
                                let target = domain.or_else(|| {
                                    guard
                                        .active_tab()
                                        .map(|t| t.domain.clone())
                                        .filter(|d| !d.is_empty())
                                });
                                if let Some(d) = target {
                                    let norm = d.trim().to_lowercase();
                                    if let Some(pos) = guard.whitelist.iter().position(|x| x == &norm) {
                                        guard.whitelist.remove(pos);
                                    } else {
                                        guard.whitelist.push(norm);
                                    }
                                    need_save_whitelist = true;
                                }
                            }
                            UiCommand::UpdateSettings { patch } => {
                                apply_settings_patch_full(&mut guard.settings, patch);
                                need_save_settings = true;
                                need_layout = true;

                                let is_home_active = guard
                                    .active_tab()
                                    .map(|t| {
                                        is_internal_home_url(&guard.paths, &t.url)
                                            || t.url == "about:blank"
                                    })
                                    .unwrap_or(false);

                                if is_home_active {
                                    let _ = ensure_home_file(
                                        &guard.paths,
                                        &guard.settings,
                                        &guard.active_space,
                                        guard.settings.adblock_enabled,
                                    );
                                    if let Some(active_id) = guard.active_tab_id {
                                        if let Some(t) =
                                            guard.tabs.iter_mut().find(|t| t.id == active_id)
                                        {
                                            t.url = "oxion://home".to_string();
                                            t.domain = "oxion://home".to_string();
                                        }
                                    }
                                }
                                apply_theme_script = Some(page_theme_script(
                                    &guard.settings.theme,
                                    &guard.settings.accent_color,
                                ));
                            }
                            UiCommand::ResetSettings => {
                                guard.settings = BrowserSettings::default();
                                need_save_settings = true;
                                need_layout = true;
                                apply_theme_script = Some(page_theme_script(
                                    &guard.settings.theme,
                                    &guard.settings.accent_color,
                                ));
                            }
                            UiCommand::ClearSessionCache => clear_cache_now = true,
                            UiCommand::OpenProfileFolder => open_folder_now = true,
                            UiCommand::ExportSettings => {
                                export_now = true;
                                force_save_session = true;
                            }
                            UiCommand::ImportSettings { json } => {
                                if let Ok(imported) = serde_json::from_str::<BrowserSettings>(&json) {
                                    guard.settings = imported;
                                    need_save_settings = true;
                                    need_layout = true;
                                    apply_theme_script = Some(page_theme_script(
                                        &guard.settings.theme,
                                        &guard.settings.accent_color,
                                    ));
                                }
                            }
                        }

                        if clear_cache_now {
                            let _ = fs::remove_file(&guard.paths.session);
                            let _ = fs::remove_file(&guard.paths.engine_bin);
                            guard.session_dirty = false;
                        }
                        if export_now {
                            let export_path = guard.paths.dir.join("settings-export.json");
                            atomic_write_json(&export_path, &guard.settings);
                        }
                        if open_folder_now {
                            #[cfg(target_os = "windows")]
                            let _ = Command::new("explorer").arg(&guard.paths.dir).spawn();
                        }
                        guard.flush_session_if_due(force_save_session);
                        if need_save_settings {
                            guard.save_settings();
                        }
                        if need_save_whitelist {
                            guard.save_whitelist();
                        }
                        if need_layout {
                            update_layout(
                                &main_window,
                                &guard,
                                &ui_webview,
                                &primary_webview,
                                &mut secondary_webview,
                                &shared_state,
                            );
                        }
                        if need_sync {
                            snapshot = Some((
                                guard.paths.clone(),
                                guard.settings.clone(),
                                guard.active_space.clone(),
                                guard.sidebar_collapsed,
                                guard.to_dto(),
                                guard.active_tab().map(|t| t.url.clone()),
                            ));
                        }
                    }

                    if let Some(s) = snapshot {
                        sync_all_views(
                            &s.0,
                            &s.1,
                            &s.2,
                            s.3,
                            &s.4,
                            &ui_webview,
                            &primary_webview,
                            &secondary_webview,
                            &settings_win,
                            s.5.as_deref(),
                        );
                    }

                    if let Some(code) = js_action {
                        let _ = primary_webview.evaluate_script(code);
                    }
                    if spin_reload {
                        let _ = ui_webview.evaluate_script(
                            "const b=document.getElementById('btn_reload');if(b){b.classList.remove('spinning');void b.offsetWidth;b.classList.add('spinning');}",
                        );
                    }
                    if trigger_cfg_anim {
                        let _ = ui_webview.evaluate_script("triggerSettingsAnim?.()");
                    }
                    if reload_primary {
                        let _ = primary_webview.evaluate_script("location.reload()");
                    }
                    if reload_secondary {
                        if let Some(sec) = secondary_webview.as_ref() {
                            let _ = sec.evaluate_script("location.reload()");
                        }
                    }
                    if let Some(script) = apply_theme_script {
                        let _ = primary_webview.evaluate_script(&script);
                        if let Some(sec) = secondary_webview.as_ref() {
                            let _ = sec.evaluate_script(&script);
                        }
                    }
                    if let Some(url) = nav_target {
                        let _ = primary_webview.load_url(&url);
                    }
                    if open_settings_now {
                        let _ = proxy.send_event(UserEvent::OpenSettingsRequested);
                    }
                }

                _ => {}
            }
        },
    );
}