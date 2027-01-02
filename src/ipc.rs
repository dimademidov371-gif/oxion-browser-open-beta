use std::fs;
use std::process::Command;

use serde::Deserialize;

use crate::AppState;
use crate::home_page::{
    ensure_home_file, is_internal_home_url, page_theme_script, resolve_nav_url,
};
use crate::state::{
    BrowserSettings, SettingsPatch, TabItem, extract_domain, normalize_input_with_settings,
};
use crate::ui_sync::{apply_settings_patch_full, atomic_write_json};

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
    CloseTab {
        id: u64,
    },
    SelectTab {
        id: u64,
    },
    Navigate {
        input: String,
    },
    SwitchSpace {
        space: String,
    },
    OpenPinned {
        url: String,
    },
    ToggleSplit,
    SetSplitRatio {
        ratio: f64,
    },
    SetAdblockEnabled {
        enabled: bool,
    },
    ToggleWhitelistDomain {
        domain: Option<String>,
    },
    UpdateSettings {
        patch: SettingsPatch,
        #[serde(default)]
        seq: Option<u64>,
    },
    ResetSettings,
    ClearSessionCache,
    OpenProfileFolder,
    ExportSettings,
    ImportSettings {
        json: String,
    },
}

#[derive(Default)]
pub struct IpcEffects {
    pub need_layout: bool,
    pub need_sync: bool,
    pub nav_target: Option<String>,
    pub open_settings_now: bool,
    pub reload_primary: bool,
    pub reload_secondary: bool,
    pub spin_reload: bool,
    pub trigger_cfg_anim: bool,
    pub apply_theme_script: Option<String>,
    pub js_action: Option<&'static str>,
    pub exit_app: bool,
}

pub fn handle_ipc_command(state: &mut AppState, cmd: UiCommand) -> IpcEffects {
    let mut fx = IpcEffects {
        need_sync: true,
        ..Default::default()
    };

    let mut need_save_settings = false;
    let mut need_save_whitelist = false;
    let mut force_save_session = false;
    let mut clear_cache_now = false;
    let mut export_now = false;
    let mut open_folder_now = false;

    match cmd {
        UiCommand::Ready | UiCommand::SettingsReady => {}
        UiCommand::IntroDone => {
            state.intro_active = false;
            fx.need_layout = true;
        }
        UiCommand::OpenSettings => {
            fx.trigger_cfg_anim = true;
            fx.open_settings_now = true;
            fx.need_sync = false;
        }
        UiCommand::MinimizeWindow => {
            fx.need_sync = false;
        }
        UiCommand::ToggleMaximizeWindow => {
            fx.need_layout = true;
            fx.need_sync = false;
        }
        UiCommand::CloseWindow => {
            if state.settings.clear_cache_on_exit {
                let _ = fs::remove_file(&state.paths.session);
                let _ = fs::remove_file(&state.paths.engine_bin);
            } else {
                state.save_session();
                state.session_dirty = false;
            }
            state.save_settings();
            state.save_whitelist();
            fx.exit_app = true;
            fx.need_sync = false;
            return fx;
        }
        UiCommand::DragWindow => {
            fx.need_sync = false;
        }
        UiCommand::ToggleSidebar => {
            state.sidebar_collapsed = !state.sidebar_collapsed;
            state.mark_session_dirty();
            fx.need_layout = true;
        }
        UiCommand::GoBack => {
            fx.js_action = Some("history.back()");
            fx.need_sync = false;
        }
        UiCommand::GoForward => {
            fx.js_action = Some("history.forward()");
            fx.need_sync = false;
        }
        UiCommand::Reload => {
            fx.spin_reload = true;
            fx.reload_primary = true;
            if state.split_mode {
                fx.reload_secondary = true;
            }
            fx.need_sync = false;
        }
        UiCommand::NewTab => {
            let id = state.alloc_tab_id();
            let space = state.active_space.clone();
            let home = if state.settings.home_url.trim().is_empty() {
                "oxion://home".to_string()
            } else {
                state.settings.home_url.clone()
            };
            state.tabs.push(TabItem {
                id,
                space,
                url: home.clone(),
                domain: extract_domain(&home),
                pinned: false,
            });
            state.active_tab_id = Some(id);
            state.mark_session_dirty();
            fx.nav_target = Some(resolve_nav_url(
                &state.paths,
                &state.settings,
                &state.active_space,
                &home,
            ));
        }
        UiCommand::CloseTab { id } => {
            let closed_space = state
                .tabs
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.space.clone())
                .unwrap_or_else(|| state.active_space.clone());
            state.tabs.retain(|t| t.id != id);

            if state.tabs.iter().all(|t| t.space != closed_space) {
                let new_id = state.alloc_tab_id();
                let home = if state.settings.home_url.trim().is_empty() {
                    "oxion://home".to_string()
                } else {
                    state.settings.home_url.clone()
                };
                state.tabs.push(TabItem {
                    id: new_id,
                    space: closed_space,
                    url: home.clone(),
                    domain: extract_domain(&home),
                    pinned: false,
                });
            }

            if state.active_tab_id == Some(id) {
                state.active_tab_id = state
                    .tabs
                    .iter()
                    .find(|t| t.space == state.active_space)
                    .or_else(|| state.tabs.first())
                    .map(|t| t.id);
                if let Some(url) = state.active_tab().map(|t| t.url.clone()) {
                    fx.nav_target = Some(resolve_nav_url(
                        &state.paths,
                        &state.settings,
                        &state.active_space,
                        &url,
                    ));
                }
            }
            if state.secondary_tab_id == Some(id) {
                state.secondary_tab_id = None;
            }
            state.mark_session_dirty();
        }
        UiCommand::SelectTab { id } => {
            let prev_id = state.active_tab_id;
            state.active_tab_id = Some(id);
            if prev_id != Some(id) {
                state.mark_session_dirty();
                if let Some(url) = state.active_tab().map(|t| t.url.clone()) {
                    fx.nav_target = Some(resolve_nav_url(
                        &state.paths,
                        &state.settings,
                        &state.active_space,
                        &url,
                    ));
                }
            }
        }
        UiCommand::Navigate { input } => {
            let normalized = normalize_input_with_settings(&state.settings, &input);
            let domain = extract_domain(&normalized);
            if let Some(active_id) = state.active_tab_id {
                if let Some(tab) = state.tabs.iter_mut().find(|t| t.id == active_id) {
                    tab.url = normalized.clone();
                    tab.domain = domain;
                }
            }
            state.mark_session_dirty();
            fx.nav_target = Some(resolve_nav_url(
                &state.paths,
                &state.settings,
                &state.active_space,
                &normalized,
            ));
        }
        UiCommand::SwitchSpace { space } => {
            state.active_space = space.clone();
            state.active_tab_id = state.tabs.iter().find(|t| t.space == space).map(|t| t.id);
            if state.active_tab_id.is_none() {
                let id = state.alloc_tab_id();
                let home = if state.settings.home_url.trim().is_empty() {
                    "oxion://home".to_string()
                } else {
                    state.settings.home_url.clone()
                };
                state.tabs.push(TabItem {
                    id,
                    space: space.clone(),
                    url: home.clone(),
                    domain: extract_domain(&home),
                    pinned: false,
                });
                state.active_tab_id = Some(id);
            }
            state.mark_session_dirty();
            if let Some(url) = state.active_tab().map(|t| t.url.clone()) {
                fx.nav_target = Some(resolve_nav_url(
                    &state.paths,
                    &state.settings,
                    &state.active_space,
                    &url,
                ));
            }
        }
        UiCommand::OpenPinned { url } => {
            let domain = extract_domain(&url);
            if let Some(active_id) = state.active_tab_id {
                if let Some(tab) = state.tabs.iter_mut().find(|t| t.id == active_id) {
                    tab.url = url.clone();
                    tab.domain = domain;
                }
            }
            state.mark_session_dirty();
            fx.nav_target = Some(resolve_nav_url(
                &state.paths,
                &state.settings,
                &state.active_space,
                &url,
            ));
        }
        UiCommand::ToggleSplit => {
            state.split_mode = !state.split_mode;
            if state.split_mode && state.secondary_tab_id.is_none() {
                state.secondary_tab_id = state.active_tab_id;
            }
            state.mark_session_dirty();
            fx.need_layout = true;
        }
        UiCommand::SetSplitRatio { ratio } => {
            state.split_ratio = ratio.clamp(0.2, 0.8);
            state.mark_session_dirty();
            fx.need_layout = true;
        }
        UiCommand::SetAdblockEnabled { enabled } => {
            state.settings.adblock_enabled = enabled;
            need_save_settings = true;
        }
        UiCommand::ToggleWhitelistDomain { domain } => {
            let target = domain.or_else(|| {
                state
                    .active_tab()
                    .map(|t| t.domain.clone())
                    .filter(|d| !d.is_empty())
            });
            if let Some(d) = target {
                let norm = d.trim().to_lowercase();
                if let Some(pos) = state.whitelist.iter().position(|x| x == &norm) {
                    state.whitelist.remove(pos);
                } else {
                    state.whitelist.push(norm);
                }
                need_save_whitelist = true;
            }
        }
        UiCommand::UpdateSettings { patch, seq: _seq } => {
            let prev_theme = state.settings.theme.clone();
            let prev_accent = state.settings.accent_color.clone();
            let prev_radius = state.settings.corner_radius;
            let prev_engine = state.settings.search_engine.clone();
            let prev_custom_search = state.settings.custom_search_url.clone();
            let prev_adblock = state.settings.adblock_enabled;

            apply_settings_patch_full(&mut state.settings, patch);
            if !state.settings.spaces.contains(&state.active_space) {
                if let Some(first_space) = state.settings.spaces.first().cloned() {
                    state.active_space = first_space;
                }
            }
            need_save_settings = true;
            fx.need_layout = true;

            let home_content_changed = state.settings.theme != prev_theme
                || state.settings.accent_color != prev_accent
                || state.settings.corner_radius != prev_radius
                || state.settings.search_engine != prev_engine
                || state.settings.custom_search_url != prev_custom_search
                || state.settings.adblock_enabled != prev_adblock;

            let is_home_active = state
                .active_tab()
                .map(|t| {
                    is_internal_home_url(&state.paths, &t.url)
                        || t.url == "about:blank"
                        || t.url == "oxion://home"
                })
                .unwrap_or(false);

            if is_home_active && home_content_changed {
                let home_url = ensure_home_file(
                    &state.paths,
                    &state.settings,
                    &state.active_space,
                    state.settings.adblock_enabled,
                );
                if let Some(active_id) = state.active_tab_id {
                    if let Some(t) = state.tabs.iter_mut().find(|t| t.id == active_id) {
                        t.url = "oxion://home".to_string();
                        t.domain = "oxion://home".to_string();
                    }
                }
                fx.nav_target = Some(home_url);
            }

            fx.apply_theme_script = Some(page_theme_script(
                &state.settings.theme,
                &state.settings.accent_color,
            ));
        }
        UiCommand::ResetSettings => {
            state.settings = BrowserSettings::default();
            need_save_settings = true;
            fx.need_layout = true;
            fx.apply_theme_script = Some(page_theme_script(
                &state.settings.theme,
                &state.settings.accent_color,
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
                state.settings = imported;
                need_save_settings = true;
                fx.need_layout = true;
                fx.apply_theme_script = Some(page_theme_script(
                    &state.settings.theme,
                    &state.settings.accent_color,
                ));
            }
        }
    }

    if clear_cache_now {
        let _ = fs::remove_file(&state.paths.session);
        let _ = fs::remove_file(&state.paths.engine_bin);
        state.session_dirty = false;
        state.refresh_cache_bytes();
    }
    if export_now {
        let export_path = state.paths.dir.join("settings-export.json");
        atomic_write_json(&export_path, &state.settings);
    }
    if open_folder_now {
        #[cfg(target_os = "windows")]
        let _ = Command::new("explorer").arg(&state.paths.dir).spawn();
    }
    state.flush_session_if_due(force_save_session);
    if need_save_settings {
        state.save_settings();
    }
    if need_save_whitelist {
        state.save_whitelist();
    }

    fx
}
