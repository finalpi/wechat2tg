(function () {
  try {
    var root = document.documentElement;
    var rawTheme = localStorage.getItem('webui-theme');
    var pref = rawTheme === 'dark' || rawTheme === 'light' || rawTheme === 'system' ? rawTheme : 'system';
    var prefersDark = Boolean(window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches);
    var dark = pref === 'dark' || (pref === 'system' && prefersDark);
    if (dark) {
      root.classList.add('dark');
    } else {
      root.classList.remove('dark');
    }
    root.setAttribute('data-theme-preference', pref);

    var pluginId = (localStorage.getItem('webui-theme-plugin') || 'campfire').trim() || 'campfire';
    root.setAttribute('data-theme-plugin', pluginId);

    var rawBubbleStyle = localStorage.getItem('webui-bubble-style') || 'tint';
    root.setAttribute('data-bubble-style', rawBubbleStyle);

    // Inject cached compiled plugin CSS synchronously before first paint (zero FOUC)
    var bootCss = localStorage.getItem('webui-theme-boot-css');
    if (bootCss && bootCss.indexOf('</style') === -1) {
      var styleEl = document.getElementById('wx-theme-plugin-style');
      if (!styleEl) {
        styleEl = document.createElement('style');
        styleEl.id = 'wx-theme-plugin-style';
        document.head.appendChild(styleEl);
      }
      styleEl.textContent = bootCss;
    }

    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      var lightColor = '#ffffff';
      var darkColor = '#0f1117';
      try {
        var metaRaw = localStorage.getItem('webui-theme-meta-color');
        if (metaRaw) {
          var parsedMeta = JSON.parse(metaRaw);
          if (parsedMeta && typeof parsedMeta.light === 'string') lightColor = parsedMeta.light;
          if (parsedMeta && typeof parsedMeta.dark === 'string') darkColor = parsedMeta.dark;
        }
      } catch (e) {}
      meta.setAttribute('content', dark ? darkColor : lightColor);
    }
  } catch (e) {}
})();
