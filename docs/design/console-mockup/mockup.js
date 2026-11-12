// Mockup behaviour only: theme switch and the phone menu. Not part of the shipped console.
(() => {
  const root = document.querySelector('.cd');
  if (!root) return;
  const KEY = 'conduit-mockup-theme';
  let saved = null;
  try { saved = localStorage.getItem(KEY); } catch (e) { /* storage unavailable: follow the system */ }
  const system = window.matchMedia('(prefers-color-scheme: dark)');
  const apply = (dark) => root.classList.toggle('dark', dark);
  apply(saved ? saved === 'dark' : system.matches);
  system.addEventListener('change', (e) => { if (!saved) apply(e.matches); });

  document.addEventListener('click', (e) => {
    if (e.target.closest('[aria-label="Switch theme"]')) {
      const dark = !root.classList.contains('dark');
      apply(dark);
      saved = dark ? 'dark' : 'light';
      try { localStorage.setItem(KEY, saved); } catch (err) { /* ignore */ }
      return;
    }
    const menu = e.target.closest('.menu-btn');
    if (menu) {
      const side = document.querySelector('.side');
      const open = side.classList.toggle('open');
      menu.setAttribute('aria-expanded', String(open));
    }
  });
})();
