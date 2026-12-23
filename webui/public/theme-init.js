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

    var pluginId = (localStorage.getItem('webui-theme-plugin') || 'classic').trim() || 'classic';
    root.setAttribute('data-theme-plugin', pluginId);

    var contrastMode = localStorage.getItem('webui-bubble-style') || 'tint';

    // Apply cached theme tokens & layout attributes via CSSOM (100% compliant with strict `style-src 'self'` CSP)
    var bootRaw = localStorage.getItem('webui-theme-boot-tokens');
    if (bootRaw) {
      try {
        var boot = JSON.parse(bootRaw);
        if (boot && typeof boot === 'object') {
          if (typeof boot.contrastMode === 'string') contrastMode = boot.contrastMode;
          if (boot.layout && typeof boot.layout === 'object') {
            var layoutMap = {
              navigation: 'data-layout-nav',
              sidebarPosition: 'data-layout-sidebar-pos',
              frameStyle: 'data-layout-frame',
              railStyle: 'data-layout-rail',
              headerStyle: 'data-layout-header',
              timelineWidth: 'data-layout-timeline',
              density: 'data-layout-density',
              bubbleShape: 'data-layout-bubble',
              radiusStyle: 'data-layout-radius',
              composerStyle: 'data-layout-composer',
              avatarShape: 'data-layout-avatar',
              avatarPosition: 'data-layout-avatar-pos',
              chrome: 'data-layout-chrome',
              unreadStyle: 'data-layout-unread',
              contactHeaderStyle: 'data-layout-contact-header',
              contactItemStyle: 'data-layout-contact-item',
              contactFilterStyle: 'data-layout-contact-filter',
              messageLayout: 'data-layout-message',
              avatarVisibility: 'data-layout-avatar-vis',
              navVisibility: 'data-layout-nav-vis',
              sidebarVisibility: 'data-layout-sidebar-vis',
              headerVisibility: 'data-layout-header-vis',
              timestampStyle: 'data-layout-timestamp',
              dayDividerStyle: 'data-layout-divider',
              chatWallpaper: 'data-layout-wallpaper'
            };
            var lKeys = Object.keys(layoutMap);
            for (var j = 0; j < lKeys.length; j++) {
              var lk = lKeys[j];
              if (typeof boot.layout[lk] === 'string') {
                root.setAttribute(layoutMap[lk], boot.layout[lk]);
              }
            }
          }
          var map = dark ? boot.dark : boot.light;
          if (map && typeof map === 'object') {
            var keys = Object.keys(map);
            for (var i = 0; i < keys.length; i++) {
              var k = keys[i];
              var v = map[k];
              if (k.indexOf('--') === 0 && typeof v === 'string') {
                root.style.setProperty(k, v);
              }
            }
          }
        }
      } catch (e) {}
    }
    root.setAttribute('data-bubble-style', contrastMode);

    try {
      var hiddenNavRaw = localStorage.getItem('webui-hidden-nav-items');
      if (hiddenNavRaw) {
        var hiddenNav = JSON.parse(hiddenNavRaw);
        if (Array.isArray(hiddenNav)) {
          for (var h = 0; h < hiddenNav.length; h++) {
            if (typeof hiddenNav[h] === 'string' && /^[a-z]+$/.test(hiddenNav[h])) {
              root.setAttribute('data-hide-nav-' + hiddenNav[h], 'true');
            }
          }
        }
      }
      var hiddenFilterRaw = localStorage.getItem('webui-hidden-filter-tabs');
      if (hiddenFilterRaw) {
        var hiddenFilters = JSON.parse(hiddenFilterRaw);
        if (Array.isArray(hiddenFilters)) {
          for (var f = 0; f < hiddenFilters.length; f++) {
            if (typeof hiddenFilters[f] === 'string' && /^[a-z]+$/.test(hiddenFilters[f])) {
              root.setAttribute('data-hide-filter-' + hiddenFilters[f], 'true');
            }
          }
        }
      }
    } catch (e) {}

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
