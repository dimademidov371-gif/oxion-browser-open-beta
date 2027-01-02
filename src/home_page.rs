use std::fs;

use crate::state::{BrowserSettings, ProfilePaths, build_search_url};

pub(crate) fn theme_colors(
    theme: &str,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match theme {
        "midnight" => ("#05070c", "#0b1020", "#e2e8f0", "#38bdf8"),
        "slate" => ("#0f172a", "#1e293b", "#e2e8f0", "#22d3ee"),
        "neon_pulse" => ("#070913", "#0d1226", "#eef2ff", "#00f0ff"),
        "emerald_grid" => ("#060d0b", "#0b1915", "#ecfdf5", "#34d399"),
        "amber_forge" => ("#0d0a06", "#1b140c", "#fffbeb", "#fbbf24"),
        _ => ("#090b10", "#10141f", "#e2e8f0", "#06b6d4"),
    }
}

pub(crate) fn build_home_html(settings: &BrowserSettings, space: &str, adblock_on: bool) -> String {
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
    let engine_js =
        serde_json::to_string(engine_label).unwrap_or_else(|_| "\"DuckDuckGo\"".to_string());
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
    <a class="tile" target="_self" href="https://github.com">GitHub</a>
    <a class="tile" target="_self" href="https://www.youtube.com">YouTube</a>
    <a class="tile" target="_self" href="https://doc.rust-lang.org">Rust Docs</a>
    <a class="tile" target="_self" href="https://www.google.com">Google</a>
  </div>
  <script>
    const tpl = {sample_js};
    const defaultEngine = {engine_js};
    const qInput = document.getElementById('q');
    const form = document.getElementById('sf');
    qInput?.addEventListener('mousedown', () => {{ window.focus(); qInput.focus(); }});
    form?.addEventListener('submit', (e) => {{
      e.preventDefault();
      const raw = (qInput?.value || '').trim();
      if (!raw) return;
      let target = '';
      if (/^https?:\/\//i.test(raw)) target = raw;
      else if (/^[^\s]+\.[^\s]+$/.test(raw)) target = 'https://' + raw;
      else target = tpl.replace('REPLACE_ME', encodeURIComponent(raw));
      window.location.assign(target);
    }});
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
      if (spans[1] && cfg.engine) spans[1].textContent = cfg.engine;
      if (spans[2] && cfg.adStatus) spans[2].textContent = cfg.adStatus;
      if (qInput) qInput.placeholder = `Поиск в ${{cfg.engine || defaultEngine}} или адрес...`;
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
    let normalized = home_path
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let lower = url.to_lowercase();
    url.starts_with("oxion://")
        || lower.contains(&normalized)
        || lower.ends_with("/oxion/home.html")
}

pub(crate) fn resolve_nav_url(
    paths: &ProfilePaths,
    settings: &BrowserSettings,
    active_space: &str,
    raw: &str,
) -> String {
    if is_internal_home_url(paths, raw) {
        ensure_home_file(paths, settings, active_space, settings.adblock_enabled)
    } else {
        raw.to_string()
    }
}

#[allow(dead_code)]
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
    let (bg, _panel, fg, _accent2) = theme_colors(theme);
    let safe_accent = serde_json::to_string(accent).unwrap_or_else(|_| "\"#6366f1\"".to_string());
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
