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
    var surfaces = ['carbon', 'onyx', 'slate', 'midnight', 'graphite'];
    var lightSurfaces = ['paper', 'cream', 'mist', 'sage', 'stone'];
    var bubbleStyles = ['tint', 'solid', 'minimal'];
    var accents = ['emerald', 'sky', 'indigo', 'amber', 'rose', 'cyan'];
    var rawSurface = localStorage.getItem('webui-surface') || '';
    var rawLightSurface = localStorage.getItem('webui-light-surface') || '';
    var rawBubbleStyle = localStorage.getItem('webui-bubble-style') || '';
    var rawAccent = localStorage.getItem('webui-accent') || '';
    var surface = surfaces.indexOf(rawSurface) >= 0 ? rawSurface : 'carbon';
    var lightSurface = lightSurfaces.indexOf(rawLightSurface) >= 0 ? rawLightSurface : 'paper';
    var bubbleStyle = bubbleStyles.indexOf(rawBubbleStyle) >= 0 ? rawBubbleStyle : 'tint';
    var accent = accents.indexOf(rawAccent) >= 0 ? rawAccent : 'emerald';
    root.setAttribute('data-surface', surface);
    root.setAttribute('data-light-surface', lightSurface);
    root.setAttribute('data-bubble-style', bubbleStyle);
    root.setAttribute('data-accent', accent);
    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      meta.setAttribute('content', dark ? '#0f1117' : '#ffffff');
    }
  } catch (e) {}
})();
