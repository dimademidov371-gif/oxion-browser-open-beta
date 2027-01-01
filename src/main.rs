mod adblock_mgr;
mod settings_win;
mod state;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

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
    SessionData, SettingsPatch, TabItem, UiStateDto, WhitelistFile, atomic_write_json,
    build_search_url, extract_domain, normalize_domains, normalize_input_with_settings,
};

const UI_HTML: &str = include_str!("../ui/index.html");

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
}

fn apply_settings_patch(settings: &mut BrowserSettings, patch: SettingsPatch) {
    if let Some(v) = patch.theme {
        settings.theme = v;
    }
    if let Some(v) = patch.accent_color {
        settings.accent_color = v;
    }
    if let Some(v) = patch.corner_radius {
        settings.corner_radius = v;
    }
    if let Some(v) = patch.sidebar_width {
        settings.sidebar_width = v;
    }
    if let Some(v) = patch.default_sidebar_collapsed {
        settings.default_sidebar_collapsed = v;
    }
    if let Some(v) = patch.default_split_ratio {
        settings.default_split_ratio = v;
    }
    if let Some(v) = patch.show_intro {
        settings.show_intro = v;
    }
    if let Some(v) = patch.intro_style {
        settings.intro_style = v;
    }
    if let Some(v) = patch.home_url {
        settings.home_url = v;
    }
    if let Some(v) = patch.search_engine {
        settings.search_engine = v;
    }
    if let Some(v) = patch.custom_search_url {
        settings.custom_search_url = v;
    }
    if let Some(v) = patch.restore_session {
        settings.restore_session = v;
    }
    if let Some(v) = patch.adblock_enabled {
        settings.adblock_enabled = v;
    }
    if let Some(v) = patch.block_popups {
        settings.block_popups = v;
    }
    if let Some(v) = patch.send_dnt {
        settings.send_dnt = v;
    }
    if let Some(v) = patch.block_third_party_trackers {
        settings.block_third_party_trackers = v;
    }
    if let Some(v) = patch.clear_cache_on_exit {
        settings.clear_cache_on_exit = v;
    }
    if let Some(v) = patch.hardware_acceleration {
        settings.hardware_acceleration = v;
    }
    if let Some(v) = patch.gpu_flags {
        settings.gpu_flags = v;
    }
    if let Some(v) = patch.proxy_mode {
        settings.proxy_mode = v;
    }
    if let Some(v) = patch.proxy_url {
        settings.proxy_url = v;
    }
    if let Some(v) = patch.spaces {
        settings.spaces = v;
    }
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
            let home = state.settings.home_url.clone();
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
    :root {{ --bg:{bg}; --panel:{panel}; --fg:{fg}; --accent:{accent}; --accent2:{accent2}; }}
    * {{ box-sizing:border-box; }}
    body {{
      margin:0; min-height:100vh; display:flex; flex-direction:column; align-items:center; justify-content:center;
      gap:24px; padding:32px; color:var(--fg); font-family:Inter,Segoe UI,system-ui,sans-serif;
      background:
        radial-gradient(circle at 50% 25%, color-mix(in srgb, var(--accent) 22%, transparent), transparent 55%),
        linear-gradient(to right, color-mix(in srgb, var(--accent) 8%, transparent) 1px, transparent 1px),
        linear-gradient(to bottom, color-mix(in srgb, var(--accent2) 8%, transparent) 1px, transparent 1px),
        var(--bg);
      background-size:auto,36px 36px,36px 36px,auto;
    }}
    .brand {{ font-size:42px; font-weight:800; letter-spacing:0.26em; text-indent:0.26em; text-shadow:0 0 28px color-mix(in srgb, var(--accent) 60%, transparent); }}
    .meta {{ display:flex; gap:10px; font-size:12px; color:var(--accent2); letter-spacing:0.08em; text-transform:uppercase; }}
    .meta span {{ padding:4px 10px; border-radius:999px; border:1px solid color-mix(in srgb, var(--accent2) 35%, transparent); background:color-mix(in srgb, var(--panel) 85%, transparent); }}
    form {{ width:min(620px, 100%); display:flex; gap:10px; }}
    input {{
      flex:1; padding:14px 18px; border-radius:14px; border:1px solid color-mix(in srgb, var(--accent2) 35%, transparent);
      background:var(--panel); color:var(--fg); font-size:15px; outline:none;
    }}
    input:focus {{ border-color:var(--accent2); box-shadow:0 0 0 3px color-mix(in srgb, var(--accent2) 20%, transparent); }}
    button {{
      padding:14px 20px; border-radius:14px; border:1px solid var(--accent);
      background:color-mix(in srgb, var(--accent) 28%, var(--panel)); color:var(--fg); font-weight:600; cursor:pointer;
    }}
    .grid {{ width:min(620px, 100%); display:grid; grid-template-columns:repeat(4,1fr); gap:10px; }}
    .tile {{
      display:block; text-decoration:none; color:var(--fg); background:var(--panel);
      border:1px solid rgba(148,163,184,0.18); border-radius:12px; padding:14px; text-align:center; font-size:13px;
    }}
    .tile:hover {{ border-color:var(--accent2); }}
  </style>
</head>
<body>
  <div class="brand">OXION</div>
  <div class="meta"><span>{space}</span><span>{engine_label}</span><span>{ad_status}</span></div>
  <form id="sf">
    <input id="q" type="text" placeholder="Поиск в {engine_label} или адрес..." autofocus />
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
    document.getElementById('sf').onsubmit = (e) => {{
      e.preventDefault();
      const raw = document.getElementById('q').value.trim();
      if (!raw) return;
      if (/^https?:\/\//i.test(raw)) location.href = raw;
      else if (/^[^\s]+\.[^\s]+$/.test(raw)) location.href = 'https://' + raw;
      else location.href = tpl.replace('REPLACE_ME', encodeURIComponent(raw));
    }};
  </script>
</body>
</html>"##
    )
}

fn ensure_home_file(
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

fn is_internal_home_url(paths: &ProfilePaths, url: &str) -> bool {
    let home_path = paths.dir.join("home.html");
    let normalized = home_path.to_string_lossy().replace('\\', "/").to_lowercase();
    let lower = url.to_lowercase();
    url.starts_with("oxion://") || lower.contains(&normalized) || lower.ends_with("/oxion/home.html")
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

fn privacy_script(send_dnt: bool, block_trackers: bool) -> String {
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

fn page_theme_script(theme: &str, accent: &str) -> String {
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

fn apply_theme_to_webviews(
    settings: &BrowserSettings,
    primary_webview: &WebView,
    secondary_webview: &Option<WebView>,
) {
    let theme_js = page_theme_script(&settings.theme, &settings.accent_color);
    let _ = primary_webview.evaluate_script(&theme_js);
    if let Some(sec) = secondary_webview.as_ref() {
        let _ = sec.evaluate_script(&theme_js);
    }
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
            let url = if is_internal_home_url(&state.paths, &raw_url) {
                ensure_home_file(
                    &state.paths,
                    &state.settings,
                    &state.active_space,
                    state.settings.adblock_enabled,
                )
            } else {
                raw_url
            };

            let shared_cb = Arc::clone(shared_state);
            let block_popups = state.settings.block_popups;
            let wv = WebViewBuilder::new()
                .with_url(&url)
                .with_navigation_handler(move |target_url: String| {
                    let guard = shared_cb.lock().unwrap();
                    if is_internal_home_url(&guard.paths, &target_url)
                        || target_url.starts_with("about:")
                    {
                        return true;
                    }
                    guard.adblock.should_allow(
                        guard.settings.adblock_enabled,
                        &guard.whitelist,
                        &target_url,
                    )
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

fn push_state(state: &AppState, ui_webview: &WebView, settings_win: &Option<SettingsWindow>) {
    if let Ok(json) = serde_json::to_string(&state.to_dto()) {
        let _ = ui_webview.evaluate_script(&format!(
            "window.renderState && window.renderState({json});"
        ));
        if let Some(sw) = settings_win.as_ref() {
            let _ = sw.webview.evaluate_script(&format!(
                "window.renderSettingsState && window.renderSettingsState({json});"
            ));
        }
    }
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
    let initial_url = if is_internal_home_url(&initial_state.paths, &initial_raw_url) {
        ensure_home_file(
            &initial_state.paths,
            &initial_state.settings,
            &initial_state.active_space,
            initial_state.settings.adblock_enabled,
        )
    } else {
        initial_raw_url
    };
    let init_show_intro = initial_state.settings.show_intro;
    let init_intro_style = serde_json::to_string(&initial_state.settings.intro_style)
        .unwrap_or_else(|_| "\"cyber_scan\"".to_string());

    let shared_state = Arc::new(Mutex::new(initial_state));

    let ui_webview = {
        let proxy_ipc = proxy.clone();
        let init_script = format!(
            "window.__OXION_INITIAL_INTRO__ = {{ show: {init_show_intro}, style: {init_intro_style} }};"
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
                let guard = shared_nav.lock().unwrap();
                if is_internal_home_url(&guard.paths, &target_url)
                    || target_url.starts_with("about:")
                {
                    return true;
                }
                guard.adblock.should_allow(
                    guard.settings.adblock_enabled,
                    &guard.whitelist,
                    &target_url,
                )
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

    {
        let guard = shared_state.lock().unwrap();
        update_layout(
            &main_window,
            &guard,
            &ui_webview,
            &primary_webview,
            &mut None,
            &shared_state,
        );
        apply_theme_to_webviews(&guard.settings, &primary_webview, &None);
        spawn_adblock_loader(proxy.clone(), guard.paths.engine_bin.clone());
    }

    let mut secondary_webview: Option<WebView> = None;
    let mut settings_win: Option<SettingsWindow> = None;

    event_loop.run(move |event, event_loop_target: &EventLoopWindowTarget<UserEvent>, control_flow| {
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
                    let guard = shared_state.lock().unwrap();
                    if guard.settings.clear_cache_on_exit {
                        let _ = fs::remove_file(&guard.paths.session);
                        let _ = fs::remove_file(&guard.paths.engine_bin);
                    } else {
                        guard.save_session();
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
                let guard = shared_state.lock().unwrap();
                let json = serde_json::to_string(&guard.to_dto()).unwrap_or_default();
                open_or_focus_settings(event_loop_target, proxy.clone(), &mut settings_win, &json);
            }

            Event::UserEvent(UserEvent::AdblockLoaded(bytes)) => {
                let guard = {
                    let mut g = shared_state.lock().unwrap();
                    g.adblock.load_bytes(&bytes);
                    g
                };
                push_state(&guard, &ui_webview, &settings_win);
                drop(guard);
            }

            Event::UserEvent(UserEvent::PageNavigated { tab_id, url }) => {
                let guard = {
                    let mut g = shared_state.lock().unwrap();
                    let is_home = is_internal_home_url(&g.paths, &url);
                    if let Some(tab) = g.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if is_home {
                            tab.url = "oxion://home".to_string();
                            tab.domain = "oxion://home".to_string();
                        } else {
                            tab.url = url.clone();
                            tab.domain = extract_domain(&url);
                        }
                    }
                    let domain = extract_domain(&url);
                    let wl = is_domain_whitelisted(&g.whitelist, &domain);
                    let priv_js = privacy_script(
                        g.settings.send_dnt,
                        g.settings.block_third_party_trackers && !wl,
                    );
                    let _ = primary_webview.evaluate_script(&priv_js);
                    let theme_js = page_theme_script(&g.settings.theme, &g.settings.accent_color);
                    let _ = primary_webview.evaluate_script(&theme_js);
                    let ad_js = cosmetic_script(&domain, g.settings.adblock_enabled, wl);
                    if !ad_js.is_empty() {
                        let _ = primary_webview.evaluate_script(&ad_js);
                    }
                    g.save_session();
                    g
                };
                push_state(&guard, &ui_webview, &settings_win);
                drop(guard);
            }

            Event::UserEvent(UserEvent::UiIpc(body))
            | Event::UserEvent(UserEvent::SettingsIpc(body)) => {
                let Ok(cmd) = serde_json::from_str::<UiCommand>(&body) else {
                    return;
                };

                match cmd {
                    UiCommand::Ready | UiCommand::SettingsReady => {
                        let guard = shared_state.lock().unwrap();
                        update_layout(
                            &main_window,
                            &guard,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        push_state(&guard, &ui_webview, &settings_win);
                    }
                    UiCommand::IntroDone => {
                        let mut g = shared_state.lock().unwrap();
                        g.intro_active = false;
                        update_layout(
                            &main_window,
                            &g,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::OpenSettings => {
                        let guard = shared_state.lock().unwrap();
                        let json = serde_json::to_string(&guard.to_dto()).unwrap_or_default();
                        open_or_focus_settings(
                            event_loop_target,
                            proxy.clone(),
                            &mut settings_win,
                            &json,
                        );
                    }
                    UiCommand::MinimizeWindow => main_window.set_minimized(true),
                    UiCommand::ToggleMaximizeWindow => {
                        let next = !main_window.is_maximized();
                        main_window.set_maximized(next);
                    }
                    UiCommand::CloseWindow => {
                        let guard = shared_state.lock().unwrap();
                        guard.save_session();
                        guard.save_settings();
                        guard.save_whitelist();
                        *control_flow = ControlFlow::Exit;
                    }
                    UiCommand::DragWindow => {
                        let _ = main_window.drag_window();
                    }
                    UiCommand::ToggleSidebar => {
                        let mut g = shared_state.lock().unwrap();
                        g.sidebar_collapsed = !g.sidebar_collapsed;
                        update_layout(
                            &main_window,
                            &g,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::GoBack => {
                        let _ = primary_webview.evaluate_script("history.back();");
                    }
                    UiCommand::GoForward => {
                        let _ = primary_webview.evaluate_script("history.forward();");
                    }
                    UiCommand::Reload => {
                        let _ = primary_webview.evaluate_script("location.reload();");
                    }
                    UiCommand::NewTab => {
                        let mut g = shared_state.lock().unwrap();
                        let id = g.alloc_tab_id();
                        let space = g.active_space.clone();
                        let home = g.settings.home_url.clone();
                        let url = if is_internal_home_url(&g.paths, &home) {
                            ensure_home_file(&g.paths, &g.settings, &space, g.settings.adblock_enabled)
                        } else {
                            home.clone()
                        };
                        g.tabs.push(TabItem {
                            id,
                            space,
                            url: home.clone(),
                            domain: extract_domain(&home),
                            pinned: false,
                        });
                        g.active_tab_id = Some(id);
                        let _ = primary_webview.load_url(&url);
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::CloseTab { id } => {
                        let mut g = shared_state.lock().unwrap();
                        g.tabs.retain(|t| t.id != id);
                        if g.active_tab_id == Some(id) {
                            g.active_tab_id = g.tabs.last().map(|t| t.id);
                        }
                        if let Some(tab) = g.active_tab().cloned() {
                            let url = if is_internal_home_url(&g.paths, &tab.url) {
                                ensure_home_file(
                                    &g.paths,
                                    &g.settings,
                                    &g.active_space,
                                    g.settings.adblock_enabled,
                                )
                            } else {
                                tab.url
                            };
                            let _ = primary_webview.load_url(&url);
                        }
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::SelectTab { id } => {
                        let mut g = shared_state.lock().unwrap();
                        g.active_tab_id = Some(id);
                        if let Some(tab) = g.active_tab().cloned() {
                            let url = if is_internal_home_url(&g.paths, &tab.url) {
                                ensure_home_file(
                                    &g.paths,
                                    &g.settings,
                                    &g.active_space,
                                    g.settings.adblock_enabled,
                                )
                            } else {
                                tab.url
                            };
                            let _ = primary_webview.load_url(&url);
                        }
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::Navigate { input } | UiCommand::OpenPinned { url: input } => {
                        let mut g = shared_state.lock().unwrap();
                        let normalized = normalize_input_with_settings(&g.settings, &input);
                        let domain = extract_domain(&normalized);
                        if let Some(active_id) = g.active_tab_id {
                            if let Some(tab) = g.tabs.iter_mut().find(|t| t.id == active_id) {
                                tab.url = normalized.clone();
                                tab.domain = domain;
                            }
                        }
                        let target = if is_internal_home_url(&g.paths, &normalized) {
                            ensure_home_file(
                                &g.paths,
                                &g.settings,
                                &g.active_space,
                                g.settings.adblock_enabled,
                            )
                        } else {
                            normalized
                        };
                        let _ = primary_webview.load_url(&target);
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::SwitchSpace { space } => {
                        let mut g = shared_state.lock().unwrap();
                        g.active_space = space;
                        if let Some(tab) = g.active_tab().cloned() {
                            let url = if is_internal_home_url(&g.paths, &tab.url) {
                                ensure_home_file(
                                    &g.paths,
                                    &g.settings,
                                    &g.active_space,
                                    g.settings.adblock_enabled,
                                )
                            } else {
                                tab.url
                            };
                            let _ = primary_webview.load_url(&url);
                        }
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::ToggleSplit => {
                        let mut g = shared_state.lock().unwrap();
                        g.split_mode = !g.split_mode;
                        update_layout(
                            &main_window,
                            &g,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::SetSplitRatio { ratio } => {
                        let mut g = shared_state.lock().unwrap();
                        g.split_ratio = ratio.clamp(0.2, 0.8);
                        update_layout(
                            &main_window,
                            &g,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        g.save_session();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::SetAdblockEnabled { enabled } => {
                        let mut g = shared_state.lock().unwrap();
                        g.settings.adblock_enabled = enabled;
                        g.save_settings();
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::ToggleWhitelistDomain { domain } => {
                        let mut g = shared_state.lock().unwrap();
                        let target = domain.or_else(|| g.active_tab().map(|t| t.domain.clone()));
                        if let Some(d) = target.filter(|s| !s.is_empty()) {
                            if let Some(pos) = g.whitelist.iter().position(|x| x == &d) {
                                g.whitelist.remove(pos);
                            } else {
                                g.whitelist.push(d);
                            }
                            g.save_whitelist();
                        }
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::UpdateSettings { patch } => {
                        let mut g = shared_state.lock().unwrap();
                        apply_settings_patch(&mut g.settings, patch);
                        apply_runtime_env(&g.settings);
                        g.save_settings();
                        apply_theme_to_webviews(&g.settings, &primary_webview, &secondary_webview);
                        update_layout(
                            &main_window,
                            &g,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::ResetSettings => {
                        let mut g = shared_state.lock().unwrap();
                        g.settings = BrowserSettings::default();
                        g.save_settings();
                        apply_theme_to_webviews(&g.settings, &primary_webview, &secondary_webview);
                        update_layout(
                            &main_window,
                            &g,
                            &ui_webview,
                            &primary_webview,
                            &mut secondary_webview,
                            &shared_state,
                        );
                        push_state(&g, &ui_webview, &settings_win);
                    }
                    UiCommand::ClearSessionCache => {
                        let engine_bin = {
                            let mut g = shared_state.lock().unwrap();
                            let _ = fs::remove_file(&g.paths.session);
                            let _ = fs::remove_file(&g.paths.engine_bin);
                            g.adblock.clear();
                            push_state(&g, &ui_webview, &settings_win);
                            g.paths.engine_bin.clone()
                        };
                        spawn_adblock_loader(proxy.clone(), engine_bin);
                    }
                    UiCommand::OpenProfileFolder => {
                        let g = shared_state.lock().unwrap();
                        #[cfg(target_os = "windows")]
                        let _ = std::process::Command::new("explorer").arg(&g.paths.dir).spawn();
                    }
                    UiCommand::ExportSettings => {
                        let g = shared_state.lock().unwrap();
                        if let Ok(json) = serde_json::to_string_pretty(&g.settings) {
                            let _ = fs::write(g.paths.dir.join("settings-export.json"), json);
                        }
                    }
                    UiCommand::ImportSettings { json } => {
                        if let Ok(imported) = serde_json::from_str::<BrowserSettings>(&json) {
                            let mut g = shared_state.lock().unwrap();
                            g.settings = imported;
                            g.save_settings();
                            apply_theme_to_webviews(
                                &g.settings,
                                &primary_webview,
                                &secondary_webview,
                            );
                            push_state(&g, &ui_webview, &settings_win);
                        }
                    }
                }
            }

            _ => {}
        }
    });
}