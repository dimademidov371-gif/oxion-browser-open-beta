use std::fs;
use std::path::PathBuf;
use std::thread;

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use tao::event_loop::EventLoopProxy;

use crate::UserEvent;
use crate::state::extract_domain;

const EASYLIST_URL: &str = "https://easylist.to/easylist/easylist.txt";
const RU_ADLIST_URL: &str = "https://raw.githubusercontent.com/easylist/ruadlist/master/ruadlist.txt";

pub struct AdblockManager {
    pub engine: Option<Engine>,
    pub ready: bool,
}

impl AdblockManager {
    pub fn load_cached(engine_bin: &PathBuf) -> Self {
        if let Ok(bytes) = fs::read(engine_bin) {
            let mut eng = Engine::default();
            if eng.deserialize(&bytes).is_ok() {
                return Self {
                    engine: Some(eng),
                    ready: true,
                };
            }
        }
        Self {
            engine: None,
            ready: false,
        }
    }

    pub fn load_bytes(&mut self, bytes: &[u8]) {
        let mut eng = Engine::default();
        if eng.deserialize(bytes).is_ok() {
            self.engine = Some(eng);
            self.ready = true;
        }
    }

    pub fn clear(&mut self) {
        self.engine = None;
        self.ready = false;
    }

    pub fn should_allow(&self, enabled: bool, whitelist: &[String], url: &str) -> bool {
        if !enabled || !self.ready {
            return true;
        }
        let domain = extract_domain(url);
        if is_domain_whitelisted(whitelist, &domain) {
            return true;
        }
        if let Some(eng) = self.engine.as_ref() {
            if let Ok(req) = Request::new(url, url, "document", "") {
                let res = eng.check_network_request(&req);
                let blocked = res.filter.is_some() && res.exception.is_none();
                return !blocked;
            }
        }
        true
    }
}

pub fn is_domain_whitelisted(whitelist: &[String], domain: &str) -> bool {
    let d = domain.trim().to_lowercase();
    if d.is_empty() {
        return false;
    }
    whitelist
        .iter()
        .any(|w| d == *w || d.ends_with(&format!(".{w}")))
}

pub fn spawn_adblock_loader(proxy: EventLoopProxy<UserEvent>, engine_bin: PathBuf) {
    thread::spawn(move || {
        let mut rules_text = String::new();
        for url in [EASYLIST_URL, RU_ADLIST_URL] {
            if let Ok(resp) = ureq::get(url).call() {
                if let Ok(body) = resp.into_string() {
                    rules_text.push_str(&body);
                    rules_text.push('\n');
                }
            }
        }
        if rules_text.trim().is_empty() {
            return;
        }

        let mut filter_set = FilterSet::new(false);
        filter_set.add_filter_list(rules_text, ParseOptions::default());
        let engine = Engine::new_with_filter_set(filter_set);
        let bytes = engine.serialize();
        let _ = fs::write(&engine_bin, &bytes);
        let _ = proxy.send_event(UserEvent::AdblockLoaded(bytes));
    });
}

pub fn cosmetic_script(domain: &str, enabled: bool, whitelisted: bool) -> String {
    if !enabled || whitelisted {
        return String::new();
    }
    let safe_domain = serde_json::to_string(domain).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"
        (() => {{
          if (window.__oxionCosmeticInstalled) return;
          window.__oxionCosmeticInstalled = true;
          const host = {safe_domain} || location.hostname;
          const selectors = [
            '[id^="google_ads_"]',
            '[id*="ad-slot"]',
            '[class*="adsbygoogle"]',
            'iframe[src*="doubleclick.net"]',
            'iframe[src*="googlesyndication.com"]'
          ];
          const hideAds = () => {{
            for (const sel of selectors) {{
              document.querySelectorAll(sel).forEach(el => {{
                el.style.setProperty('display', 'none', 'important');
              }});
            }}
          }};
          hideAds();
          new MutationObserver(hideAds).observe(document.documentElement || document.body, {{
            childList: true,
            subtree: true
          }});
          console.debug('[Oxion AdBlock] active on', host);
        }})();
        "#
    )
}