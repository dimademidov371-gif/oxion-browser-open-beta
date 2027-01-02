use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const SIDEBAR_COLLAPSED_WIDTH: f64 = 56.0;
pub const DEFAULT_SPLIT_RATIO: f64 = 0.5;

fn default_true() -> bool {
    true
}

fn default_intro_style() -> String {
    "cyber_scan".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutSettings {
    pub toggle_sidebar: String,
    pub new_tab: String,
    pub toggle_split: String,
    pub open_settings: String,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            toggle_sidebar: "Ctrl+B".to_string(),
            new_tab: "Ctrl+T".to_string(),
            toggle_split: "Ctrl+Shift+S".to_string(),
            open_settings: "Ctrl+Comma".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserSettings {
    pub home_url: String,
    pub restore_session: bool,
    pub default_sidebar_collapsed: bool,
    pub default_split_ratio: f64,
    pub adblock_enabled: bool,
    pub block_popups: bool,
    #[serde(default = "default_true")]
    pub show_intro: bool,
    #[serde(default = "default_intro_style")]
    pub intro_style: String,
    #[serde(default = "default_true")]
    pub show_outro: bool,
    #[serde(default = "default_true")]
    pub ui_animations: bool,
    pub search_engine: String,
    pub custom_search_url: String,
    pub autocomplete_domains: bool,
    pub open_external_in_new_tab: bool,
    pub close_last_tab_behavior: String,
    pub tab_sleep_enabled: bool,
    pub tab_sleep_minutes: u32,
    pub send_dnt: bool,
    pub block_third_party_trackers: bool,
    pub clear_cache_on_exit: bool,
    pub theme: String,
    pub accent_color: String,
    pub sidebar_width: f64,
    pub corner_radius: u32,
    pub ui_language: String,
    pub hardware_acceleration: bool,
    pub gpu_flags: String,
    pub downloads_dir: String,
    pub ask_download_path: bool,
    pub proxy_mode: String,
    pub proxy_url: String,
    pub spaces: Vec<String>,
    pub shortcuts: ShortcutSettings,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        let default_dl = dirs::download_dir()
            .unwrap_or_else(|| PathBuf::from("Downloads"))
            .to_string_lossy()
            .to_string();

        Self {
            home_url: "oxion://home".to_string(),
            restore_session: true,
            default_sidebar_collapsed: false,
            default_split_ratio: DEFAULT_SPLIT_RATIO,
            adblock_enabled: true,
            block_popups: true,
            show_intro: true,
            intro_style: "cyber_scan".to_string(),
            show_outro: true,
            ui_animations: true,
            search_engine: "duckduckgo".to_string(),
            custom_search_url: "https://duckduckgo.com/?q=%s".to_string(),
            autocomplete_domains: true,
            open_external_in_new_tab: true,
            close_last_tab_behavior: "home".to_string(),
            tab_sleep_enabled: true,
            tab_sleep_minutes: 15,
            send_dnt: true,
            block_third_party_trackers: true,
            clear_cache_on_exit: false,
            theme: "obsidian".to_string(),
            accent_color: "#6366f1".to_string(),
            sidebar_width: 270.0,
            corner_radius: 12,
            ui_language: "ru".to_string(),
            hardware_acceleration: true,
            gpu_flags: String::new(),
            downloads_dir: default_dl,
            ask_download_path: false,
            proxy_mode: "system".to_string(),
            proxy_url: String::new(),
            spaces: vec!["Дом".to_string(), "Работа".to_string(), "Игры".to_string()],
            shortcuts: ShortcutSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SettingsPatch {
    pub home_url: Option<String>,
    pub restore_session: Option<bool>,
    pub default_sidebar_collapsed: Option<bool>,
    pub default_split_ratio: Option<f64>,
    pub adblock_enabled: Option<bool>,
    pub block_popups: Option<bool>,
    pub show_intro: Option<bool>,
    pub intro_style: Option<String>,
    pub show_outro: Option<bool>,
    pub ui_animations: Option<bool>,
    pub search_engine: Option<String>,
    pub custom_search_url: Option<String>,
    pub autocomplete_domains: Option<bool>,
    pub open_external_in_new_tab: Option<bool>,
    pub close_last_tab_behavior: Option<String>,
    pub tab_sleep_enabled: Option<bool>,
    pub tab_sleep_minutes: Option<u32>,
    pub send_dnt: Option<bool>,
    pub block_third_party_trackers: Option<bool>,
    pub clear_cache_on_exit: Option<bool>,
    pub theme: Option<String>,
    pub accent_color: Option<String>,
    pub sidebar_width: Option<f64>,
    pub corner_radius: Option<u32>,
    pub ui_language: Option<String>,
    pub hardware_acceleration: Option<bool>,
    pub gpu_flags: Option<String>,
    pub downloads_dir: Option<String>,
    pub ask_download_path: Option<bool>,
    pub proxy_mode: Option<String>,
    pub proxy_url: Option<String>,
    pub spaces: Option<Vec<String>>,
    pub shortcuts: Option<ShortcutSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabItem {
    pub id: u64,
    pub space: String,
    pub url: String,
    pub domain: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionData {
    pub active_space: String,
    pub active_tab_id: Option<u64>,
    pub secondary_tab_id: Option<u64>,
    pub sidebar_collapsed: bool,
    pub split_mode: bool,
    pub split_ratio: f64,
    pub next_tab_id: u64,
    pub tabs: Vec<TabItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WhitelistFile {
    pub domains: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticsInfo {
    pub cache_bytes: u64,
    pub os_arch: String,
    pub proxy_active: String,
    pub gpu_mode: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiStateDto {
    pub profile_dir: String,
    pub active_space: String,
    pub active_tab_id: Option<u64>,
    pub secondary_tab_id: Option<u64>,
    pub sidebar_collapsed: bool,
    pub sidebar_width: f64,
    pub split_mode: bool,
    pub split_ratio: f64,
    pub adblock_enabled: bool,
    pub adblock_ready: bool,
    pub active_domain: Option<String>,
    pub active_domain_whitelisted: bool,
    pub whitelist: Vec<String>,
    pub settings: BrowserSettings,
    pub tabs: Vec<TabItem>,
    pub diagnostics: DiagnosticsInfo,
}

#[derive(Debug, Clone)]
pub struct ProfilePaths {
    pub dir: PathBuf,
    pub settings: PathBuf,
    pub whitelist: PathBuf,
    pub session: PathBuf,
    pub engine_bin: PathBuf,
}

impl ProfilePaths {
    pub fn resolve() -> Self {
        let base = dirs::config_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("oxion");
        let _ = fs::create_dir_all(&dir);
        Self {
            settings: dir.join("settings.json"),
            whitelist: dir.join("whitelist.json"),
            session: dir.join("session.json"),
            engine_bin: dir.join("adblock_engine.bin"),
            dir,
        }
    }
}

pub fn extract_domain(url: &str) -> String {
    if url.starts_with("oxion://") || url.starts_with("about:") {
        return url.to_string();
    }
    let without_scheme = url.split("://").nth(1).unwrap_or(url);
    let host = without_scheme.split('/').next().unwrap_or("");
    host.trim_start_matches("www.").to_lowercase()
}

pub fn normalize_domains(domains: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = domains
        .into_iter()
        .map(|d| {
            d.trim()
                .to_lowercase()
                .trim_start_matches("www.")
                .to_string()
        })
        .filter(|d| !d.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn build_search_url(settings: &BrowserSettings, query: &str) -> String {
    let encoded = urlencoding::encode(query);
    match settings.search_engine.as_str() {
        "google" => format!("https://www.google.com/search?q={encoded}"),
        "yandex" => format!("https://yandex.ru/search/?text={encoded}"),
        "startpage" => format!("https://www.startpage.com/sp/search?query={encoded}"),
        "custom" => {
            if settings.custom_search_url.contains("%s") {
                settings.custom_search_url.replace("%s", &encoded)
            } else {
                format!("https://duckduckgo.com/?q={encoded}")
            }
        }
        _ => format!("https://duckduckgo.com/?q={encoded}"),
    }
}

pub fn normalize_input_with_settings(settings: &BrowserSettings, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return settings.home_url.clone();
    }
    if trimmed.starts_with("oxion://") || trimmed.starts_with("about:") {
        return trimmed.to_string();
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("file://")
    {
        return trimmed.to_string();
    }
    if !trimmed.contains(' ') && trimmed.contains('.') {
        return format!("https://{trimmed}");
    }
    build_search_url(settings, trimmed)
}
