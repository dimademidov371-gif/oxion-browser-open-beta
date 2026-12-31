#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    cell::RefCell,
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use adblock::{engine::Engine, request::Request};
use serde::{Deserialize, Serialize};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{Window, WindowBuilder},
};
use wry::{Rect, WebView, WebViewBuilder};

const SIDEBAR_WIDTH: f64 = 250.0;
const SPLIT_GAP: f64 = 4.0;
const DEFAULT_HOME_URL: &str = "https://www.google.com";

#[derive(Clone)]
struct AppPaths {
    cache_file: PathBuf,
    cache_tmp_file: PathBuf,
    session_file: PathBuf,
    session_tmp_file: PathBuf,
}

impl AppPaths {
    fn resolve() -> Self {
        let base_dir = env::var_os("LOCALAPPDATA")
            .or_else(|| env::var_os("APPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));

        let app_dir = base_dir.join("Oxion");
        let _ = fs::create_dir_all(&app_dir);

        Self {
            cache_file: app_dir.join("adblock_cache.txt"),
            cache_tmp_file: app_dir.join("adblock_cache.txt.tmp"),
            session_file: app_dir.join("session.json"),
            session_tmp_file: app_dir.join("session.json.tmp"),
        }
    }
}

#[derive(Debug)]
enum UserEvent {
    IpcMessage(String),
    NavigationChanged { tab_id: usize, url: String },
    OpenInNewTab { url: String },
    CloseActiveTab,
    FocusAddressBar,
    GoBack,
    GoForward,
    ReloadActive,
    AdblockRulesLoaded(String),
    RequestBlocked,
}

#[cfg(windows)]
mod win_hotkey {
    use super::{EventLoopProxy, UserEvent};
    use std::sync::{
        OnceLock,
        atomic::{AtomicIsize, Ordering},
    };
    use tao::{platform::windows::WindowExtWindows, window::Window};

    type HWND = isize;
    type HHOOK = isize;
    type LRESULT = isize;
    type WPARAM = usize;
    type LPARAM = isize;

    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const VK_CONTROL: i32 = 0x11;
    const VK_MENU: i32 = 0x12;
    const VK_LEFT: u32 = 0x25;
    const VK_RIGHT: u32 = 0x27;
    const VK_L: u32 = 0x4C;
    const VK_R: u32 = 0x52;
    const VK_T: u32 = 0x54;
    const VK_W: u32 = 0x57;

    #[repr(C)]
    struct KBDLLHOOKSTRUCT {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    unsafe extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            lpfn: HOOKPROC,
            h_mod: isize,
            dw_thread_id: u32,
        ) -> HHOOK;
        fn UnhookWindowsHookEx(hhk: HHOOK) -> i32;
        fn CallNextHookEx(hhk: HHOOK, n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn GetForegroundWindow() -> HWND;
        fn GetAncestor(hwnd: HWND, ga_flags: u32) -> HWND;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn GetMessageW(
            lp_msg: *mut MSG,
            h_wnd: HWND,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
    }

    type HOOKPROC = unsafe extern "system" fn(code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: u32,
        w_param: WPARAM,
        l_param: LPARAM,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    const GA_ROOT: u32 = 2;

    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
    static PROXY: OnceLock<EventLoopProxy<UserEvent>> = OnceLock::new();

    fn is_oxion_focused() -> bool {
        let target = MAIN_HWND.load(Ordering::Relaxed);
        if target == 0 {
            return false;
        }
        unsafe {
            let fg = GetForegroundWindow();
            if fg == 0 {
                return false;
            }
            fg == target || GetAncestor(fg, GA_ROOT) == target
        }
    }

    fn key_down(vk: i32) -> bool {
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    }

    unsafe extern "system" fn hook_proc(code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
        if code >= 0 && (w_param == WM_KEYDOWN || w_param == WM_SYSKEYDOWN) && is_oxion_focused() {
            let ptr = l_param as *const KBDLLHOOKSTRUCT;
            if !ptr.is_null() {
                let kb = unsafe { &*ptr };
                let ctrl = key_down(VK_CONTROL);
                let alt = key_down(VK_MENU);

                if let Some(proxy) = PROXY.get() {
                    if ctrl && !alt {
                        match kb.vk_code {
                            VK_T => {
                                let _ = proxy.send_event(UserEvent::OpenInNewTab {
                                    url: super::DEFAULT_HOME_URL.to_string(),
                                });
                                return 1;
                            }
                            VK_W => {
                                let _ = proxy.send_event(UserEvent::CloseActiveTab);
                                return 1;
                            }
                            VK_R => {
                                let _ = proxy.send_event(UserEvent::ReloadActive);
                                return 1;
                            }
                            VK_L => {
                                let _ = proxy.send_event(UserEvent::FocusAddressBar);
                                return 1;
                            }
                            _ => {}
                        }
                    } else if alt && !ctrl {
                        match kb.vk_code {
                            VK_LEFT => {
                                let _ = proxy.send_event(UserEvent::GoBack);
                                return 1;
                            }
                            VK_RIGHT => {
                                let _ = proxy.send_event(UserEvent::GoForward);
                                return 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        unsafe { CallNextHookEx(0, code, w_param, l_param) }
    }

    pub fn install(window: &Window, proxy: EventLoopProxy<UserEvent>) {
        MAIN_HWND.store(window.hwnd() as isize, Ordering::Relaxed);
        let _ = PROXY.set(proxy);

        std::thread::spawn(|| unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, hook_proc, 0, 0);
            if hook == 0 {
                return;
            }
            let mut msg = MSG {
                hwnd: 0,
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt_x: 0,
                pt_y: 0,
            };
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {}
            let _ = UnhookWindowsHookEx(hook);
        });
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum UiCommand {
    Ready,
    Navigate { input: String },
    NewTab { url: Option<String> },
    SelectTab { id: usize },
    CloseTab { id: usize },
    SwitchSpace { space: String },
    ToggleSplit,
    OpenPinned { url: String },
    GoBack,
    GoForward,
    Reload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedTab {
    id: usize,
    space: String,
    url: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedSession {
    active_space: String,
    active_tab_by_space: HashMap<String, usize>,
    split_mode: bool,
    split_left_id: Option<usize>,
    split_right_id: Option<usize>,
    tabs: Vec<SavedTab>,
}

#[derive(Debug, Clone, Serialize)]
struct TabDto {
    id: usize,
    space: String,
    url: String,
    domain: String,
}

#[derive(Debug, Serialize)]
struct UiStateDto {
    active_space: String,
    active_tab_id: Option<usize>,
    split_mode: bool,
    split_left_id: Option<usize>,
    split_right_id: Option<usize>,
    blocked_count: usize,
    adblock_ready: bool,
    tabs: Vec<TabDto>,
}

struct TabItem {
    id: usize,
    space: String,
    url: String,
    domain: String,
    webview: WebView,
}

struct BrowserState {
    tabs: Vec<TabItem>,
    next_tab_id: usize,
    active_space: String,
    active_tab_by_space: HashMap<String, usize>,
    split_mode: bool,
    split_left_id: Option<usize>,
    split_right_id: Option<usize>,
    adblock_ready: bool,
}

impl BrowserState {
    fn new() -> Self {
        let mut active_tab_by_space = HashMap::new();
        active_tab_by_space.insert("Дом".to_string(), 0);
        active_tab_by_space.insert("Работа".to_string(), 0);
        active_tab_by_space.insert("Игры".to_string(), 0);

        Self {
            tabs: Vec::new(),
            next_tab_id: 1,
            active_space: "Дом".to_string(),
            active_tab_by_space,
            split_mode: false,
            split_left_id: None,
            split_right_id: None,
            adblock_ready: false,
        }
    }

    fn current_active_tab_id(&self) -> Option<usize> {
        let candidate = self.active_tab_by_space.get(&self.active_space).copied();
        if let Some(id) = candidate {
            if self
                .tabs
                .iter()
                .any(|t| t.id == id && t.space == self.active_space)
            {
                return Some(id);
            }
        }
        self.tabs
            .iter()
            .find(|t| t.space == self.active_space)
            .map(|t| t.id)
    }

    fn set_active_tab(&mut self, id: usize) {
        if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
            let space = tab.space.clone();
            self.active_space = space.clone();
            self.active_tab_by_space.insert(space, id);

            if self.split_mode && self.split_left_id != Some(id) && self.split_right_id != Some(id) {
                self.split_right_id = Some(id);
            }
        }
    }

    fn sync_split_tabs(&mut self) {
        let space_tabs: Vec<usize> = self
            .tabs
            .iter()
            .filter(|t| t.space == self.active_space)
            .map(|t| t.id)
            .collect();

        if space_tabs.is_empty() {
            self.split_left_id = None;
            self.split_right_id = None;
            return;
        }

        let left_valid = self
            .split_left_id
            .map(|id| space_tabs.contains(&id))
            .unwrap_or(false);
        if !left_valid {
            self.split_left_id = self
                .current_active_tab_id()
                .or_else(|| space_tabs.first().copied());
        }

        let right_valid = self
            .split_right_id
            .map(|id| space_tabs.contains(&id) && Some(id) != self.split_left_id)
            .unwrap_or(false);
        if !right_valid {
            self.split_right_id = space_tabs
                .iter()
                .copied()
                .find(|id| Some(*id) != self.split_left_id);
        }
    }

    fn to_dto(&self, blocked_count: usize) -> UiStateDto {
        let active_tab_id = self.current_active_tab_id();
        let tabs = self
            .tabs
            .iter()
            .map(|t| TabDto {
                id: t.id,
                space: t.space.clone(),
                url: t.url.clone(),
                domain: t.domain.clone(),
            })
            .collect();

        UiStateDto {
            active_space: self.active_space.clone(),
            active_tab_id,
            split_mode: self.split_mode,
            split_left_id: self.split_left_id,
            split_right_id: self.split_right_id,
            blocked_count,
            adblock_ready: self.adblock_ready,
            tabs,
        }
    }

    fn save_session(&self, paths: &AppPaths) {
        let session = SavedSession {
            active_space: self.active_space.clone(),
            active_tab_by_space: self.active_tab_by_space.clone(),
            split_mode: self.split_mode,
            split_left_id: self.split_left_id,
            split_right_id: self.split_right_id,
            tabs: self
                .tabs
                .iter()
                .map(|t| SavedTab {
                    id: t.id,
                    space: t.space.clone(),
                    url: t.url.clone(),
                })
                .collect(),
        };

        if let Ok(json) = serde_json::to_string_pretty(&session) {
            if fs::write(&paths.session_tmp_file, &json).is_ok() {
                let _ = fs::rename(&paths.session_tmp_file, &paths.session_file);
            }
        }
    }
}

fn load_saved_session(paths: &AppPaths) -> Option<SavedSession> {
    let raw = fs::read_to_string(&paths.session_file).ok()?;
    let session: SavedSession = serde_json::from_str(&raw).ok()?;
    if session.tabs.is_empty() {
        return None;
    }
    Some(session)
}

fn extract_domain(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);

    let host_port = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("Новая вкладка");

    let host = host_port.split(':').next().unwrap_or(host_port);
    let clean_host = host.strip_prefix("www.").unwrap_or(host);

    if clean_host.is_empty() {
        "Новая вкладка".to_string()
    } else {
        clean_host.to_string()
    }
}

fn normalize_input_to_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return DEFAULT_HOME_URL.to_string();
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }

    let looks_like_domain =
        !trimmed.contains(' ') && (trimmed.contains('.') || trimmed.starts_with("localhost"));

    if looks_like_domain {
        format!("https://{}", trimmed)
    } else {
        let encoded = encode_uri_component(trimmed);
        format!("https://www.google.com/search?q={}", encoded)
    }
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    out
}

fn logical_rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x.max(0.0), y.max(0.0)).into(),
        size: LogicalSize::new(width.max(1.0), height.max(1.0)).into(),
    }
}

fn update_layout(window: &Window, ui_webview: &WebView, state: &mut BrowserState) {
    let scale = window.scale_factor();
    let inner_size = window.inner_size().to_logical::<f64>(scale);
    let win_w = inner_size.width.max(SIDEBAR_WIDTH + 100.0);
    let win_h = inner_size.height.max(200.0);

    let _ = ui_webview.set_bounds(logical_rect(0.0, 0.0, SIDEBAR_WIDTH, win_h));

    let content_x = SIDEBAR_WIDTH;
    let content_w = (win_w - SIDEBAR_WIDTH).max(1.0);

    if state.split_mode {
        state.sync_split_tabs();
        let half_w = ((content_w - SPLIT_GAP) / 2.0).max(1.0);
        let right_x = content_x + half_w + SPLIT_GAP;

        let left_id = state.split_left_id;
        let right_id = state.split_right_id;

        for tab in &state.tabs {
            if tab.space != state.active_space {
                let _ = tab.webview.set_visible(false);
                continue;
            }

            if Some(tab.id) == left_id {
                let _ = tab.webview.set_visible(true);
                let _ = tab
                    .webview
                    .set_bounds(logical_rect(content_x, 0.0, half_w, win_h));
            } else if Some(tab.id) == right_id {
                let _ = tab.webview.set_visible(true);
                let _ = tab
                    .webview
                    .set_bounds(logical_rect(right_x, 0.0, half_w, win_h));
            } else {
                let _ = tab.webview.set_visible(false);
            }
        }
    } else {
        let active_id = state.current_active_tab_id();
        for tab in &state.tabs {
            if tab.space == state.active_space && Some(tab.id) == active_id {
                let _ = tab.webview.set_visible(true);
                let _ = tab
                    .webview
                    .set_bounds(logical_rect(content_x, 0.0, content_w, win_h));
            } else {
                let _ = tab.webview.set_visible(false);
            }
        }
    }
}

fn push_state_to_ui(ui_webview: &WebView, state: &BrowserState, blocked_count: &AtomicUsize) {
    let dto = state.to_dto(blocked_count.load(Ordering::Relaxed));
    if let Ok(json) = serde_json::to_string(&dto) {
        let script = format!("if (window.renderState) window.renderState({});", json);
        let _ = ui_webview.evaluate_script(&script);
    }
}

fn spawn_adblock_loader(proxy: EventLoopProxy<UserEvent>, paths: AppPaths) {
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .build();

        let urls = [
            "https://easylist.to/easylist/easylist.txt",
            "https://easylist-downloads.adblockplus.org/ruadlist.txt",
        ];

        let mut combined_rules = String::new();
        let mut downloaded_any = false;

        for url in urls {
            if let Ok(resp) = agent.get(url).call() {
                if resp.status() == 200 {
                    if let Ok(text) = resp.into_string() {
                        if !text.trim().is_empty() {
                            combined_rules.push_str(&text);
                            combined_rules.push('\n');
                            downloaded_any = true;
                        }
                    }
                }
            }
        }

        if downloaded_any && !combined_rules.is_empty() {
            if fs::write(&paths.cache_tmp_file, &combined_rules).is_ok() {
                let _ = fs::rename(&paths.cache_tmp_file, &paths.cache_file);
            }
            let _ = proxy.send_event(UserEvent::AdblockRulesLoaded(combined_rules));
        } else if Path::new(&paths.cache_file).exists() {
            if let Ok(cached) = fs::read_to_string(&paths.cache_file) {
                if !cached.trim().is_empty() {
                    let _ = proxy.send_event(UserEvent::AdblockRulesLoaded(cached));
                }
            }
        }
    });
}

fn create_tab_webview(
    window: &Window,
    tab_id: usize,
    url: &str,
    proxy: EventLoopProxy<UserEvent>,
    engine: Rc<RefCell<Engine>>,
    blocked_count: Arc<AtomicUsize>,
) -> wry::Result<WebView> {
    let nav_proxy = proxy.clone();
    let new_win_proxy = proxy.clone();

    WebViewBuilder::new()
        .with_url(url)
        .with_bounds(logical_rect(SIDEBAR_WIDTH, 0.0, 950.0, 800.0))
        .with_new_window_req_handler(move |target_url| {
            if target_url.starts_with("http://") || target_url.starts_with("https://") {
                let _ = new_win_proxy.send_event(UserEvent::OpenInNewTab { url: target_url });
            }
            false
        })
        .with_navigation_handler(move |target_url| {
            if target_url.starts_with("http://") || target_url.starts_with("https://") {
                if let Ok(req) = Request::new(&target_url, "", "document", "") {
                    let res = engine.borrow().check_network_request(&req);
                    if res.filter.is_some() {
                        blocked_count.fetch_add(1, Ordering::Relaxed);
                        let _ = proxy.send_event(UserEvent::RequestBlocked);
                        return false;
                    }
                }
            }

            let _ = nav_proxy.send_event(UserEvent::NavigationChanged {
                tab_id,
                url: target_url,
            });
            true
        })
        .build_as_child(window)
}

fn open_new_tab(
    window: &Window,
    state: &mut BrowserState,
    space: &str,
    url: &str,
    proxy: EventLoopProxy<UserEvent>,
    engine: Rc<RefCell<Engine>>,
    blocked_count: Arc<AtomicUsize>,
) {
    let tab_id = state.next_tab_id;
    state.next_tab_id += 1;

    if let Ok(webview) = create_tab_webview(window, tab_id, url, proxy, engine, blocked_count) {
        let domain = extract_domain(url);
        state.tabs.push(TabItem {
            id: tab_id,
            space: space.to_string(),
            url: url.to_string(),
            domain,
            webview,
        });
        state.set_active_tab(tab_id);
    }
}

fn restore_or_init_tabs(
    window: &Window,
    state: &mut BrowserState,
    paths: &AppPaths,
    proxy: EventLoopProxy<UserEvent>,
    engine: Rc<RefCell<Engine>>,
    blocked_count: Arc<AtomicUsize>,
) {
    if let Some(saved) = load_saved_session(paths) {
        let mut max_id = 0usize;
        for tab in &saved.tabs {
            let safe_url = if tab.url.starts_with("http://") || tab.url.starts_with("https://") {
                tab.url.as_str()
            } else {
                DEFAULT_HOME_URL
            };

            if let Ok(webview) = create_tab_webview(
                window,
                tab.id,
                safe_url,
                proxy.clone(),
                Rc::clone(&engine),
                Arc::clone(&blocked_count),
            ) {
                max_id = max_id.max(tab.id);
                state.tabs.push(TabItem {
                    id: tab.id,
                    space: tab.space.clone(),
                    url: safe_url.to_string(),
                    domain: extract_domain(safe_url),
                    webview,
                });
            }
        }

        if !state.tabs.is_empty() {
            state.next_tab_id = max_id + 1;
            state.active_space = saved.active_space;
            state.active_tab_by_space = saved.active_tab_by_space;
            state.split_mode = saved.split_mode;
            state.split_left_id = saved.split_left_id;
            state.split_right_id = saved.split_right_id;
            return;
        }
    }

    open_new_tab(
        window,
        state,
        "Дом",
        DEFAULT_HOME_URL,
        proxy,
        engine,
        blocked_count,
    );
}

fn main() -> wry::Result<()> {
    let paths = AppPaths::resolve();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Oxion Browser")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(720.0, 480.0))
        .build(&event_loop)
        .expect("Не удалось создать окно Oxion");

    #[cfg(windows)]
    win_hotkey::install(&window, proxy.clone());

    let initial_rules = fs::read_to_string(&paths.cache_file).unwrap_or_default();
    let has_cached_rules = !initial_rules.trim().is_empty();
    let adblock_engine = Rc::new(RefCell::new(Engine::new_with_list_text(&initial_rules)));
    let blocked_count = Arc::new(AtomicUsize::new(0));

    spawn_adblock_loader(proxy.clone(), paths.clone());

    let ipc_proxy = proxy.clone();
    let ui_html = include_str!("../ui/index.html");
    let ui_webview = WebViewBuilder::new()
        .with_html(ui_html)
        .with_bounds(logical_rect(0.0, 0.0, SIDEBAR_WIDTH, 820.0))
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::IpcMessage(req.body().to_string()));
        })
        .build_as_child(&window)?;

    let mut state = BrowserState::new();
    state.adblock_ready = has_cached_rules;

    restore_or_init_tabs(
        &window,
        &mut state,
        &paths,
        proxy.clone(),
        Rc::clone(&adblock_engine),
        Arc::clone(&blocked_count),
    );
    update_layout(&window, &ui_webview, &mut state);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                state.save_session(&paths);
                *control_flow = ControlFlow::Exit;
            }

            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                update_layout(&window, &ui_webview, &mut state);
            }

            Event::UserEvent(user_event) => match user_event {
                UserEvent::AdblockRulesLoaded(rules_text) => {
                    *adblock_engine.borrow_mut() = Engine::new_with_list_text(&rules_text);
                    state.adblock_ready = true;
                    push_state_to_ui(&ui_webview, &state, &blocked_count);
                }

                UserEvent::RequestBlocked => {
                    let count = blocked_count.load(Ordering::Relaxed);
                    let script = format!(
                        "if (window.updateBlockedCount) window.updateBlockedCount({});",
                        count
                    );
                    let _ = ui_webview.evaluate_script(&script);
                }

                UserEvent::NavigationChanged { tab_id, url } => {
                    if let Some(tab) = state.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.url = url.clone();
                        tab.domain = extract_domain(&url);
                    }
                    state.save_session(&paths);
                    push_state_to_ui(&ui_webview, &state, &blocked_count);
                }

                UserEvent::OpenInNewTab { url } => {
                    let space = state.active_space.clone();
                    open_new_tab(
                        &window,
                        &mut state,
                        &space,
                        &url,
                        proxy.clone(),
                        Rc::clone(&adblock_engine),
                        Arc::clone(&blocked_count),
                    );
                    update_layout(&window, &ui_webview, &mut state);
                    state.save_session(&paths);
                    push_state_to_ui(&ui_webview, &state, &blocked_count);
                }

                UserEvent::CloseActiveTab => {
                    if let Some(id) = state.current_active_tab_id() {
                        let closed_space = state
                            .tabs
                            .iter()
                            .find(|t| t.id == id)
                            .map(|t| t.space.clone());

                        state.tabs.retain(|t| t.id != id);

                        if let Some(space) = closed_space {
                            if !state.tabs.iter().any(|t| t.space == space) {
                                open_new_tab(
                                    &window,
                                    &mut state,
                                    &space,
                                    DEFAULT_HOME_URL,
                                    proxy.clone(),
                                    Rc::clone(&adblock_engine),
                                    Arc::clone(&blocked_count),
                                );
                            }
                        }

                        update_layout(&window, &ui_webview, &mut state);
                        state.save_session(&paths);
                        push_state_to_ui(&ui_webview, &state, &blocked_count);
                    }
                }

                UserEvent::FocusAddressBar => {
                    let _ = ui_webview.evaluate_script(
                        "const el = document.getElementById('url-input'); if (el) { el.focus(); el.select(); }",
                    );
                }

                UserEvent::GoBack => {
                    if let Some(active_id) = state.current_active_tab_id() {
                        if let Some(tab) = state.tabs.iter().find(|t| t.id == active_id) {
                            let _ = tab.webview.evaluate_script("history.back()");
                        }
                    }
                }

                UserEvent::GoForward => {
                    if let Some(active_id) = state.current_active_tab_id() {
                        if let Some(tab) = state.tabs.iter().find(|t| t.id == active_id) {
                            let _ = tab.webview.evaluate_script("history.forward()");
                        }
                    }
                }

                UserEvent::ReloadActive => {
                    if let Some(active_id) = state.current_active_tab_id() {
                        if let Some(tab) = state.tabs.iter().find(|t| t.id == active_id) {
                            let _ = tab.webview.evaluate_script("location.reload()");
                        }
                    }
                }

                UserEvent::IpcMessage(raw) => {
                    let Ok(cmd) = serde_json::from_str::<UiCommand>(&raw) else {
                        return;
                    };

                    match cmd {
                        UiCommand::Ready => {
                            update_layout(&window, &ui_webview, &mut state);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::Navigate { input } => {
                            let target_url = normalize_input_to_url(&input);
                            if let Some(active_id) = state.current_active_tab_id() {
                                if let Some(tab) = state.tabs.iter_mut().find(|t| t.id == active_id)
                                {
                                    tab.url = target_url.clone();
                                    tab.domain = extract_domain(&target_url);
                                    let _ = tab.webview.load_url(&target_url);
                                }
                            } else {
                                let space = state.active_space.clone();
                                open_new_tab(
                                    &window,
                                    &mut state,
                                    &space,
                                    &target_url,
                                    proxy.clone(),
                                    Rc::clone(&adblock_engine),
                                    Arc::clone(&blocked_count),
                                );
                                update_layout(&window, &ui_webview, &mut state);
                            }
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::NewTab { url } => {
                            let target_url = url.unwrap_or_else(|| DEFAULT_HOME_URL.to_string());
                            let space = state.active_space.clone();
                            open_new_tab(
                                &window,
                                &mut state,
                                &space,
                                &target_url,
                                proxy.clone(),
                                Rc::clone(&adblock_engine),
                                Arc::clone(&blocked_count),
                            );
                            update_layout(&window, &ui_webview, &mut state);
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::OpenPinned { url } => {
                            let space = state.active_space.clone();
                            if let Some(existing_id) = state
                                .tabs
                                .iter()
                                .find(|t| t.space == space && t.url.starts_with(&url))
                                .map(|t| t.id)
                            {
                                state.set_active_tab(existing_id);
                            } else {
                                open_new_tab(
                                    &window,
                                    &mut state,
                                    &space,
                                    &url,
                                    proxy.clone(),
                                    Rc::clone(&adblock_engine),
                                    Arc::clone(&blocked_count),
                                );
                            }
                            update_layout(&window, &ui_webview, &mut state);
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::SelectTab { id } => {
                            state.set_active_tab(id);
                            update_layout(&window, &ui_webview, &mut state);
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::CloseTab { id } => {
                            let closed_space = state
                                .tabs
                                .iter()
                                .find(|t| t.id == id)
                                .map(|t| t.space.clone());

                            state.tabs.retain(|t| t.id != id);

                            if let Some(space) = closed_space {
                                let has_tabs_in_space =
                                    state.tabs.iter().any(|t| t.space == space);
                                if !has_tabs_in_space {
                                    open_new_tab(
                                        &window,
                                        &mut state,
                                        &space,
                                        DEFAULT_HOME_URL,
                                        proxy.clone(),
                                        Rc::clone(&adblock_engine),
                                        Arc::clone(&blocked_count),
                                    );
                                }
                            }

                            update_layout(&window, &ui_webview, &mut state);
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::SwitchSpace { space } => {
                            state.active_space = space.clone();
                            let has_tabs = state.tabs.iter().any(|t| t.space == space);
                            if !has_tabs {
                                open_new_tab(
                                    &window,
                                    &mut state,
                                    &space,
                                    DEFAULT_HOME_URL,
                                    proxy.clone(),
                                    Rc::clone(&adblock_engine),
                                    Arc::clone(&blocked_count),
                                );
                            }
                            update_layout(&window, &ui_webview, &mut state);
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::ToggleSplit => {
                            state.split_mode = !state.split_mode;
                            if state.split_mode {
                                let space = state.active_space.clone();
                                let count_in_space =
                                    state.tabs.iter().filter(|t| t.space == space).count();
                                if count_in_space < 2 {
                                    let current = state.current_active_tab_id();
                                    open_new_tab(
                                        &window,
                                        &mut state,
                                        &space,
                                        DEFAULT_HOME_URL,
                                        proxy.clone(),
                                        Rc::clone(&adblock_engine),
                                        Arc::clone(&blocked_count),
                                    );
                                    if let Some(prev_id) = current {
                                        state.split_left_id = Some(prev_id);
                                        state.split_right_id = state.current_active_tab_id();
                                        state.set_active_tab(prev_id);
                                    }
                                } else {
                                    state.split_left_id = state.current_active_tab_id();
                                    state.sync_split_tabs();
                                }
                            }
                            update_layout(&window, &ui_webview, &mut state);
                            state.save_session(&paths);
                            push_state_to_ui(&ui_webview, &state, &blocked_count);
                        }

                        UiCommand::GoBack => {
                            if let Some(active_id) = state.current_active_tab_id() {
                                if let Some(tab) = state.tabs.iter().find(|t| t.id == active_id) {
                                    let _ = tab.webview.evaluate_script("history.back()");
                                }
                            }
                        }

                        UiCommand::GoForward => {
                            if let Some(active_id) = state.current_active_tab_id() {
                                if let Some(tab) = state.tabs.iter().find(|t| t.id == active_id) {
                                    let _ = tab.webview.evaluate_script("history.forward()");
                                }
                            }
                        }

                        UiCommand::Reload => {
                            if let Some(active_id) = state.current_active_tab_id() {
                                if let Some(tab) = state.tabs.iter().find(|t| t.id == active_id) {
                                    let _ = tab.webview.evaluate_script("location.reload()");
                                }
                            }
                        }
                    }
                }
            },

            _ => {}
        }
    });
}