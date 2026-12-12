(function () {
  try {
    var root = document.documentElement;
    var theme = localStorage.getItem('webui-theme');
    var dark = theme === 'dark' || (!theme && window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches);
    if (dark) {
      root.classList.add('dark');
    } else {
      root.classList.remove('dark');
    }
    var surfaces = ['carbon', 'onyx', 'slate', 'midnight', 'graphite'];
    var accents = ['emerald', 'sky', 'indigo', 'amber', 'rose', 'cyan'];
    var rawSurface = localStorage.getItem('webui-surface') || '';
    var rawAccent = localStorage.getItem('webui-accent') || '';
    var surface = surfaces.indexOf(rawSurface) >= 0 ? rawSurface : 'carbon';
    var accent = accents.indexOf(rawAccent) >= 0 ? rawAccent : 'emerald';
    root.setAttribute('data-surface', surface);
    root.setAttribute('data-accent', accent);
    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      meta.setAttribute('content', dark ? '#0f1117' : '#ffffff');
    }
  } catch (e) {}
})();
