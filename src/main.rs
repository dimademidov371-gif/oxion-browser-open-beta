#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod adblock_mgr;
mod home_page;
mod ipc;
mod settings_win;
mod state;
mod ui_sync;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tao::dpi::{LogicalPosition, LogicalSize, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Icon, Window, WindowBuilder};
use wry::{PageLoadEvent, Rect, WebView, WebViewBuilder};

use adblock_mgr::{AdblockManager, is_domain_whitelisted, spawn_adblock_loader};
use home_page::{is_internal_home_url, page_theme_script, resolve_nav_url};
use ipc::{UiCommand, handle_ipc_command};
use settings_win::{
    SettingsWindow, handle_settings_close, handle_settings_resize, open_or_focus_settings,
};
use state::{
    BrowserSettings, DEFAULT_SPLIT_RATIO, DiagnosticsInfo, ProfilePaths, SIDEBAR_COLLAPSED_WIDTH,
    SessionData, TabItem, UiStateDto, WhitelistFile, extract_domain, normalize_domains,
};
use ui_sync::{atomic_write_json, build_root_tokens_script, inject_theme_css, sync_all_views};

const UI_HTML: &str = include_str!("../ui/index.html");
const SESSION_SAVE_INTERVAL: Duration = Duration::from_secs(2);
const OUTRO_FALLBACK_TIMEOUT: Duration = Duration::from_millis(900);

#[derive(Debug, Clone)]
pub enum UserEvent {
    UiIpc(String),
    SettingsIpc(String),
    OpenSettingsRequested,
    AdblockLoaded(Vec<u8>),
    PageNavigated { tab_id: u64, url: String },
    OutroTimeout(u64),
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
    outro_active: bool,
    outro_seq: u64,
    next_tab_id: u64,
    tabs: Vec<TabItem>,
    adblock: AdblockManager,
    session_dirty: bool,
    last_session_save: Instant,
    cached_cache_bytes: u64,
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
        let cached_cache_bytes = dir_size_bytes(&paths.dir);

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
            outro_active: false,
            outro_seq: 0,
            next_tab_id: 1,
            tabs: Vec::new(),
            adblock,
            session_dirty: false,
            last_session_save: Instant::now(),
            cached_cache_bytes,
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
                        state.next_tab_id = sess
                            .next_tab_id
                            .max(state.tabs.iter().map(|t| t.id).max().unwrap_or(0) + 1);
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

    fn refresh_cache_bytes(&mut self) {
        self.cached_cache_bytes = dir_size_bytes(&self.paths.dir);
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

    fn persist_on_exit(&mut self) {
        if self.settings.clear_cache_on_exit {
            let _ = fs::remove_file(&self.paths.session);
            let _ = fs::remove_file(&self.paths.engine_bin);
        } else {
            self.save_session();
            self.session_dirty = false;
        }
        self.save_settings();
        self.save_whitelist();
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
                cache_bytes: self.cached_cache_bytes,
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

    if state.intro_active || state.outro_active {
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
        layout_webview(
            primary_webview,
            content_x,
            0.0,
            left_w,
            logical.height.max(1.0),
        );

        if secondary_webview.is_none() {
            let raw_url = state
                .secondary_tab_id
                .and_then(|id| state.tabs.iter().find(|t| t.id == id))
                .map(|t| t.url.clone())
                .unwrap_or_else(|| state.settings.home_url.clone());
            let url = resolve_nav_url(&state.paths, &state.settings, &state.active_space, &raw_url);

            let shared_cb = Arc::clone(shared_state);
            let block_popups = state.settings.block_popups;
            let wv = WebViewBuilder::new()
                .with_background_color((9, 11, 16, 255))
                .with_url(&url)
                .with_navigation_handler(move |target_url: String| {
                    if target_url.starts_with("about:")
                        || target_url.starts_with("blob:")
                        || target_url.starts_with("data:")
                    {
                        return true;
                    }
                    let guard = shared_cb.lock().unwrap();
                    let enabled = guard.settings.adblock_enabled;
                    let allow_internal = is_internal_home_url(&guard.paths, &target_url);
                    if allow_internal || !enabled || !guard.adblock.ready {
                        return true;
                    }
                    guard
                        .adblock
                        .should_allow(enabled, &guard.whitelist, &target_url)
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
        false,
    );
}

fn extract_ipc_cmd_name(raw: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    val.get("cmd")?.as_str().map(|s| s.to_string())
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
    let initial_url = resolve_nav_url(
        &initial_state.paths,
        &initial_state.settings,
        &initial_state.active_space,
        &initial_raw_url,
    );
    let init_show_intro = initial_state.settings.show_intro;
    let init_intro_style = serde_json::to_string(&initial_state.settings.intro_style)
        .unwrap_or_else(|_| "\"cyber_scan\"".to_string());
    let init_tokens =
        build_root_tokens_script(&initial_state.settings, initial_state.sidebar_collapsed);
    let ui_html = inject_theme_css(UI_HTML);

    let shared_state = Arc::new(Mutex::new(initial_state));

    let ui_webview = {
        let proxy_ipc = proxy.clone();
        let init_script = format!(
            "window.__OXION_INITIAL_INTRO__ = {{ show: {init_show_intro}, style: {init_intro_style} }};\n{init_tokens}"
        );
        WebViewBuilder::new()
            .with_background_color((9, 11, 16, 255))
            .with_html(&ui_html)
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
            .with_background_color((9, 11, 16, 255))
            .with_url(&initial_url)
            .with_navigation_handler(move |target_url: String| {
                if target_url.starts_with("about:")
                    || target_url.starts_with("blob:")
                    || target_url.starts_with("data:")
                {
                    return true;
                }
                let guard = shared_nav.lock().unwrap();
                let enabled = guard.settings.adblock_enabled;
                let allow_internal = is_internal_home_url(&guard.paths, &target_url);
                if allow_internal || !enabled || !guard.adblock.ready {
                    return true;
                }
                guard
                    .adblock
                    .should_allow(enabled, &guard.whitelist, &target_url)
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
                        guard.persist_on_exit();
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

                Event::UserEvent(UserEvent::OutroTimeout(seq)) => {
                    let mut guard = shared_state.lock().unwrap();
                    if guard.outro_active && guard.outro_seq == seq {
                        guard.persist_on_exit();
                        *control_flow = ControlFlow::Exit;
                    }
                }

                Event::UserEvent(UserEvent::OpenSettingsRequested) => {
                    let dto_json = {
                        let mut guard = shared_state.lock().unwrap();
                        guard.refresh_cache_bytes();
                        serde_json::to_string(&guard.to_dto()).unwrap_or_default()
                    };
                    open_or_focus_settings(
                        event_loop_target,
                        proxy.clone(),
                        &mut settings_win,
                        &dto_json,
                    );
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
                        false,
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
                        false,
                    );
                }

                Event::UserEvent(UserEvent::UiIpc(raw))
                | Event::UserEvent(UserEvent::SettingsIpc(raw)) => {
                    let cmd_name = extract_ipc_cmd_name(&raw);
                    match cmd_name.as_deref() {
                        Some("request_close") => {
                            let outro_seq = {
                                let mut guard = shared_state.lock().unwrap();
                                if !guard.settings.show_outro || !guard.settings.ui_animations {
                                    guard.persist_on_exit();
                                    *control_flow = ControlFlow::Exit;
                                    return;
                                }
                                guard.outro_active = true;
                                guard.outro_seq += 1;
                                update_layout(
                                    &main_window,
                                    &guard,
                                    &ui_webview,
                                    &primary_webview,
                                    &mut secondary_webview,
                                    &shared_state,
                                );
                                guard.outro_seq
                            };
                            let _ = ui_webview.evaluate_script("window.startFullscreenOutro?.()");
                            let proxy_outro = proxy.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(OUTRO_FALLBACK_TIMEOUT);
                                let _ = proxy_outro.send_event(UserEvent::OutroTimeout(outro_seq));
                            });
                            return;
                        }
                        Some("outro_done") => {
                            let mut guard = shared_state.lock().unwrap();
                            if guard.outro_active {
                                guard.persist_on_exit();
                                *control_flow = ControlFlow::Exit;
                            }
                            return;
                        }
                        _ => {}
                    }

                    let Ok(cmd) = serde_json::from_str::<UiCommand>(&raw) else {
                        eprintln!("[oxion] bad ipc cmd: {raw}");
                        return;
                    };

                    let is_min = matches!(cmd, UiCommand::MinimizeWindow);
                    let is_max = matches!(cmd, UiCommand::ToggleMaximizeWindow);
                    let is_drag = matches!(cmd, UiCommand::DragWindow);

                    let (fx, snapshot) = {
                        let mut guard = shared_state.lock().unwrap();
                        let fx = handle_ipc_command(&mut guard, cmd);
                        if fx.exit_app {
                            guard.persist_on_exit();
                            *control_flow = ControlFlow::Exit;
                            return;
                        }
                        if fx.need_layout {
                            update_layout(
                                &main_window,
                                &guard,
                                &ui_webview,
                                &primary_webview,
                                &mut secondary_webview,
                                &shared_state,
                            );
                        }
                        let snap = if fx.need_sync {
                            Some((
                                guard.paths.clone(),
                                guard.settings.clone(),
                                guard.active_space.clone(),
                                guard.sidebar_collapsed,
                                guard.to_dto(),
                                guard.active_tab().map(|t| t.url.clone()),
                            ))
                        } else {
                            None
                        };
                        (fx, snap)
                    };

                    if is_min {
                        main_window.set_minimized(true);
                    }
                    if is_max {
                        main_window.set_maximized(!main_window.is_maximized());
                    }
                    if is_drag {
                        let _ = main_window.drag_window();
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
                            fx.nav_target.is_none(),
                        );
                    }

                    if let Some(code) = fx.js_action {
                        let _ = primary_webview.evaluate_script(code);
                    }
                    if fx.spin_reload {
                        let _ = ui_webview.evaluate_script(
                            "const b=document.getElementById('btn_reload');if(b){b.classList.remove('spinning');void b.offsetWidth;b.classList.add('spinning');}",
                        );
                    }
                    if fx.trigger_cfg_anim {
                        let _ = ui_webview.evaluate_script("triggerSettingsAnim?.()");
                    }
                    if fx.reload_primary {
                        let _ = primary_webview.evaluate_script("location.reload()");
                    }
                    if fx.reload_secondary {
                        if let Some(sec) = secondary_webview.as_ref() {
                            let _ = sec.evaluate_script("location.reload()");
                        }
                    }
                    if let Some(script) = fx.apply_theme_script.as_deref() {
                        let _ = primary_webview.evaluate_script(script);
                        if let Some(sec) = secondary_webview.as_ref() {
                            let _ = sec.evaluate_script(script);
                        }
                    }
                    if let Some(url) = fx.nav_target.as_deref() {
                        let _ = primary_webview.load_url(url);
                    }
                    if fx.open_settings_now {
                        let _ = proxy.send_event(UserEvent::OpenSettingsRequested);
                    }
                }

                _ => {}
            }
        },
    );
}
