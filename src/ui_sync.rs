use std::fs;
use std::path::Path;

use serde::Serialize;
use wry::WebView;

use crate::home_page::{ensure_home_file, is_internal_home_url};
use crate::settings_win::SettingsWindow;
use crate::state::{BrowserSettings, ProfilePaths, SettingsPatch, UiStateDto};

pub const THEME_CSS: &str = include_str!("../ui/theme.css");

pub fn inject_theme_css(html: &str) -> String {
    let style_block = format!("<style id=\"__oxion_theme_css\">{THEME_CSS}</style>");
    if html.contains("<style id=\"__oxion_theme_css\"></style>") {
        html.replace("<style id=\"__oxion_theme_css\"></style>", &style_block)
    } else {
        format!("{style_block}\n{html}")
    }
}

pub fn atomic_write_json<T: Serialize + ?Sized>(path: &Path, value: &T) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(data) = serde_json::to_string_pretty(value) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, data).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

pub fn apply_settings_patch_full(settings: &mut BrowserSettings, patch: SettingsPatch) {
    if let Some(v) = patch.theme {
        settings.theme = v;
    }
    if let Some(v) = patch.accent_color {
        settings.accent_color = v;
    }
    if let Some(v) = patch.corner_radius {
        settings.corner_radius = v.clamp(4, 24);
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
    if let Some(v) = patch.spaces {
        if !v.is_empty() {
            settings.spaces = v;
        }
    }
    if let Some(v) = patch.sidebar_width {
        settings.sidebar_width = v.clamp(180.0, 420.0);
    }
    if let Some(v) = patch.default_sidebar_collapsed {
        settings.default_sidebar_collapsed = v;
    }
    if let Some(v) = patch.default_split_ratio {
        settings.default_split_ratio = v.clamp(0.2, 0.8);
    }
    if let Some(v) = patch.show_intro {
        settings.show_intro = v;
    }
    if let Some(v) = patch.intro_style {
        settings.intro_style = v;
    }
    if let Some(v) = patch.show_outro {
        settings.show_outro = v;
    }
    if let Some(v) = patch.ui_animations {
        settings.ui_animations = v;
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
    if let Some(v) = patch.autocomplete_domains {
        settings.autocomplete_domains = v;
    }
    if let Some(v) = patch.open_external_in_new_tab {
        settings.open_external_in_new_tab = v;
    }
    if let Some(v) = patch.close_last_tab_behavior {
        settings.close_last_tab_behavior = v;
    }
    if let Some(v) = patch.tab_sleep_enabled {
        settings.tab_sleep_enabled = v;
    }
    if let Some(v) = patch.tab_sleep_minutes {
        settings.tab_sleep_minutes = v;
    }
    if let Some(v) = patch.ui_language {
        settings.ui_language = v;
    }
    if let Some(v) = patch.downloads_dir {
        settings.downloads_dir = v;
    }
    if let Some(v) = patch.ask_download_path {
        settings.ask_download_path = v;
    }
    if let Some(v) = patch.shortcuts {
        settings.shortcuts = v;
    }
}

pub fn build_root_tokens_script(settings: &BrowserSettings, sidebar_collapsed: bool) -> String {
    let settings_json = serde_json::to_string(settings).unwrap_or_else(|_| "{}".to_string());
    let width = if sidebar_collapsed {
        56.0
    } else {
        settings.sidebar_width.clamp(180.0, 420.0)
    };
    format!(
        r#"
        (() => {{
          const s = {settings_json};
          const animEnabled = s.ui_animations !== false;
          window.__OXION_SETTINGS__ = s;
          document.documentElement.dataset.theme = s.theme || 'obsidian';
          document.documentElement.dataset.animations = animEnabled ? 'on' : 'off';
          document.documentElement.style.setProperty('--accent', s.accent_color || '#6366f1');
          document.documentElement.style.setProperty('--radius', (s.corner_radius || 12) + 'px');
          document.documentElement.style.setProperty('--oxion-sidebar-w', '{width}px');
          document.documentElement.style.setProperty('--oxion-anim-scale', animEnabled ? '1' : '0');
          if (typeof window.applyOxionTheme === 'function') window.applyOxionTheme(s);
          window.dispatchEvent(new CustomEvent('oxion:settings', {{ detail: s }}));
        }})();
        "#
    )
}

pub fn sync_all_views(
    paths: &ProfilePaths,
    settings: &BrowserSettings,
    active_space: &str,
    sidebar_collapsed: bool,
    dto: &UiStateDto,
    ui_webview: &WebView,
    primary_webview: &WebView,
    secondary_webview: &Option<WebView>,
    settings_win: &Option<SettingsWindow>,
    current_url: Option<&str>,
    allow_home_reload: bool,
) {
    let dto_json = serde_json::to_string(dto).unwrap_or_else(|_| "{}".to_string());
    let tokens_script = build_root_tokens_script(settings, sidebar_collapsed);

    let ui_script = format!(
        r#"
        {tokens_script}
        if (typeof window.renderState === 'function') window.renderState({dto_json});
        "#
    );
    let _ = ui_webview.evaluate_script(&ui_script);

    let is_home = current_url
        .map(|u| is_internal_home_url(paths, u))
        .unwrap_or(false);
    let home_url_opt = if allow_home_reload && is_home {
        Some(ensure_home_file(
            paths,
            settings,
            active_space,
            settings.adblock_enabled,
        ))
    } else {
        None
    };

    let (bg, panel, fg, accent2) = match settings.theme.as_str() {
        "midnight" => ("#05070c", "#0b1020", "#e2e8f0", "#38bdf8"),
        "slate" => ("#0f172a", "#1e293b", "#e2e8f0", "#22d3ee"),
        "neon_pulse" => ("#070913", "#0d1226", "#eef2ff", "#00f0ff"),
        "emerald_grid" => ("#060d0b", "#0b1915", "#ecfdf5", "#34d399"),
        "amber_forge" => ("#0d0a06", "#1b140c", "#fffbeb", "#fbbf24"),
        _ => ("#090b10", "#10141f", "#e2e8f0", "#06b6d4"),
    };
    let safe_accent =
        serde_json::to_string(&settings.accent_color).unwrap_or_else(|_| "\"#6366f1\"".to_string());
    let safe_space = serde_json::to_string(active_space).unwrap_or_else(|_| "\"Дом\"".to_string());
    let ad_label = if settings.adblock_enabled {
        "AdBlock ON"
    } else {
        "AdBlock OFF"
    };
    let radius = settings.corner_radius.clamp(4, 24);

    let page_script = format!(
        r#"
        (() => {{
          const accent = {safe_accent};
          const radius = {radius};
          const cfg = {{
            theme: "{theme}",
            bg: "{bg}",
            panel: "{panel}",
            fg: "{fg}",
            accent,
            accent2: "{accent2}",
            radius,
            space: {safe_space},
            adStatus: "{ad_label}"
          }};
          window.__OXION_HOME_CFG__ = cfg;
          let el = document.getElementById('__oxion_theme_style');
          if (!el) {{
            el = document.createElement('style');
            el.id = '__oxion_theme_style';
            (document.head || document.documentElement).appendChild(el);
          }}
          el.textContent = `:root {{ --oxion-bg: ${{cfg.bg}}; --oxion-fg: ${{cfg.fg}}; --oxion-accent: ${{accent}}; color-scheme: dark; }} ::selection {{ background: ${{accent}}; color: #fff; }}`;
          if (typeof window.applyOxionHomeTheme === 'function') {{
            window.applyOxionHomeTheme(cfg);
          }}
        }})();
        "#,
        theme = settings.theme
    );

    let _ = primary_webview.evaluate_script(&page_script);
    if let Some(sec) = secondary_webview.as_ref() {
        let _ = sec.evaluate_script(&page_script);
    }

    if let Some(home_url) = home_url_opt {
        let _ = primary_webview.load_url(&home_url);
    }

    if let Some(sw) = settings_win.as_ref() {
        let settings_script = format!(
            r#"
            {tokens_script}
            if (typeof window.renderSettingsState === 'function') {{
              window.renderSettingsState({dto_json});
            }} else if (typeof window.applySettings === 'function') {{
              window.applySettings({dto_json});
            }}
            "#
        );
        let _ = sw.webview.evaluate_script(&settings_script);
    }
}
