use crate::UserEvent;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    window::{Window, WindowBuilder, WindowId},
};
use wry::{Rect, WebView, WebViewBuilder};

pub struct SettingsWindow {
    pub window: Rc<Window>,
    pub webview: WebView,
}

const SETTINGS_HTML: &str = include_str!("../ui/settings.html");

impl SettingsWindow {
    pub fn new(
        event_loop: &EventLoopWindowTarget<UserEvent>,
        proxy: EventLoopProxy<UserEvent>,
        settings_json: &str,
    ) -> wry::Result<Self> {
        let window = Rc::new(
            WindowBuilder::new()
                .with_title("Oxion — Настройки")
                .with_inner_size(LogicalSize::new(760.0, 520.0))
                .with_decorations(false)
                .with_visible(false)
                .build(event_loop)
                .expect("failed to create settings window"),
        );

        #[cfg(target_os = "windows")]
        apply_dark_dwm(&window);

        let win_for_ipc = Rc::clone(&window);
        let init_script = format!(
            "window.__OXION_INITIAL_SETTINGS__ = {settings_json}; \
             window.addEventListener('DOMContentLoaded', () => {{ \
               if (window.applySettings) window.applySettings(window.__OXION_INITIAL_SETTINGS__); \
             }});"
        );

        let ipc_proxy = proxy.clone();
        let on_ipc = RefCell::new(move |payload: Value, win: &Window| {
            match payload.get("cmd").and_then(|v| v.as_str()) {
                Some("settings_ready") => {
                    let _ = win.set_focus();
                }
                Some("save_settings") => {
                    if let Some(cfg) = payload.get("settings") {
                        let msg = serde_json::json!({
                            "cmd": "update_settings",
                            "patch": cfg
                        })
                        .to_string();
                        let _ = ipc_proxy.send_event(UserEvent::SettingsIpc(msg));
                    }
                }
                Some("reset_settings") => {
                    let _ = ipc_proxy.send_event(UserEvent::SettingsIpc(
                        r#"{"cmd":"reset_settings"}"#.to_string(),
                    ));
                }
                _ => {}
            }
        });

        let webview = WebViewBuilder::new()
            .with_background_color((9, 11, 16, 255))
            .with_html(SETTINGS_HTML)
            .with_initialization_script(&init_script)
            .with_ipc_handler(move |msg| {
                let raw = msg.body().to_string();
                if let Ok(payload) = serde_json::from_str::<Value>(&raw) {
                    match payload.get("cmd").and_then(|v| v.as_str()) {
                        Some("drag_window") => {
                            let _ = win_for_ipc.drag_window();
                        }
                        Some("minimize_window") => win_for_ipc.set_minimized(true),
                        Some("toggle_maximize_window") => {
                            let next = !win_for_ipc.is_maximized();
                            win_for_ipc.set_maximized(next);
                        }
                        Some("close_window") => {
                            win_for_ipc.set_visible(false);
                        }
                        Some("settings_ready") | Some("save_settings") | Some("reset_settings") => {
                            if let Ok(cb) = on_ipc.try_borrow_mut() {
                                (cb)(payload, &win_for_ipc);
                            }
                        }
                        _ => {
                            let _ = proxy.send_event(UserEvent::SettingsIpc(raw));
                        }
                    }
                }
            })
            .build_as_child(&*window)?;

        let created = Self { window, webview };
        created.resize();
        Ok(created)
    }

    pub fn resize(&self) {
        let size = self.window.inner_size();
        let scale = self.window.scale_factor();
        let logical_size = size.to_logical::<f64>(scale);
        let _ = self.webview.set_bounds(Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: LogicalSize::new(logical_size.width, logical_size.height).into(),
        });
    }

    pub fn show_and_focus(&self) {
        self.resize();
        self.window.set_visible(true);
        self.window.set_minimized(false);
        self.window.set_focus();
    }

    pub fn eval_settings(&self, settings_json: &str) {
        let script = format!("window.applySettings && window.applySettings({settings_json});");
        let _ = self.webview.evaluate_script(&script);
    }
}

pub fn open_or_focus_settings(
    event_loop: &EventLoopWindowTarget<UserEvent>,
    proxy: EventLoopProxy<UserEvent>,
    settings_win: &mut Option<SettingsWindow>,
    settings_json: &str,
) {
    if let Some(existing) = settings_win.as_ref() {
        existing.eval_settings(settings_json);
        existing.show_and_focus();
        return;
    }

    match SettingsWindow::new(event_loop, proxy, settings_json) {
        Ok(created) => {
            created.eval_settings(settings_json);
            created.show_and_focus();
            *settings_win = Some(created);
        }
        Err(err) => {
            eprintln!("Failed to open settings window: {err}");
        }
    }
}

pub fn handle_settings_close(
    settings_win: &mut Option<SettingsWindow>,
    window_id: WindowId,
) -> bool {
    if let Some(existing) = settings_win.as_ref() {
        if existing.window.id() == window_id {
            existing.window.set_visible(false);
            return true;
        }
    }
    false
}

pub fn handle_settings_resize(settings_win: &Option<SettingsWindow>, window_id: WindowId) {
    if let Some(existing) = settings_win.as_ref() {
        if existing.window.id() == window_id {
            existing.resize();
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_dark_dwm(window: &Window) {
    use tao::platform::windows::WindowExtWindows;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const core::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    let hwnd = window.hwnd() as isize;
    if hwnd == 0 {
        return;
    }

    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let caption: u32 = 0x00100b09;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&caption as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        let border: u32 = 0x00291b06;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}