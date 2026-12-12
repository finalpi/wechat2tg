(function () {
  try {
    var root = document.documentElement;
    var theme = localStorage.getItem('webui-theme');
    if (theme === 'dark' || (!theme && window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches)) {
      root.classList.add('dark');
    }
    var surface = localStorage.getItem('webui-surface') || 'carbon';
    var accent = localStorage.getItem('webui-accent') || 'emerald';
    root.setAttribute('data-surface', surface);
    root.setAttribute('data-accent', accent);
  } catch (e) {}
})();
