(() => {
  function applyOxionTheme(cfg) {
    if (!cfg) return;
    const root = document.documentElement;
    if (cfg.theme) root.dataset.theme = cfg.theme;
    if (cfg.accent_color) root.style.setProperty("--accent", cfg.accent_color);
    if (typeof cfg.corner_radius === "number") {
      root.style.setProperty("--radius", `${cfg.corner_radius}px`);
    }
    if (typeof cfg.sidebar_width === "number") {
      root.style.setProperty("--sidebar-w", `${cfg.sidebar_width}px`);
    }
    root.dataset.sidebarCollapsed = cfg.sidebar_collapsed ? "1" : "0";
  }

  window.applyOxionTheme = applyOxionTheme;

  window.oxionPatchSettings = (patch) => {
    const current = window.__OXION_SETTINGS__ || {};
    const next = { ...current, ...patch };
    applyOxionTheme(next);
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify({ cmd: "update_settings", patch }));
    }
  };

  window.addEventListener("oxion:settings", (e) => applyOxionTheme(e.detail));
  if (window.__OXION_SETTINGS__) applyOxionTheme(window.__OXION_SETTINGS__);
})();