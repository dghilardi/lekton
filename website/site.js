(() => {
  const root = document.documentElement;
  const preference = window.matchMedia('(prefers-color-scheme: dark)');
  const toggle = document.querySelector('[data-theme-toggle]');
  const syncTheme = () => {
    const mode = root.dataset.themeMode;
    root.dataset.theme = mode === 'system' ? (preference.matches ? 'dark' : 'light') : mode;
    for (const source of document.querySelectorAll('.gallery source')) {
      source.media = root.dataset.theme === 'dark' ? 'all' : 'not all';
    }
    toggle.setAttribute('aria-label', toggle.dataset[`${mode}Label`]);
    toggle.title = toggle.dataset[`${mode}Label`];
  };
  toggle.hidden = false;
  toggle.addEventListener('click', () => {
    const modes = ['system', 'light', 'dark'];
    const next = modes[(modes.indexOf(root.dataset.themeMode) + 1) % modes.length];
    root.dataset.themeMode = next;
    try {
      if (next === 'system') localStorage.removeItem('lekton-theme');
      else localStorage.setItem('lekton-theme', next);
    } catch { /* The selected theme still works when storage is unavailable. */ }
    syncTheme();
  });
  preference.addEventListener('change', syncTheme);
  syncTheme();

  const viewer = document.querySelector('.viewer');
  if (viewer?.showModal) {
    const zoom = document.querySelector('.zoom');
    zoom.hidden = false;
    zoom.addEventListener('click', () => {
      const screenshot = document.querySelector('.gallery :checked + label + figure img');
      const image = new Image();
      image.alt = screenshot.alt;
      image.src = screenshot.currentSrc || screenshot.src;
      const frame = viewer.querySelector('div');
      frame.replaceChildren(image);
      viewer.showModal();
      frame.scrollLeft = (frame.scrollWidth - frame.clientWidth) / 2;
    });
    viewer.addEventListener('click', event => {
      if (event.target === viewer) viewer.close();
    });
  }

  const stages = [...document.querySelectorAll('input[name="stage"]')];
  for (const controls of document.querySelectorAll('.controls')) {
    controls.hidden = false;
    controls.addEventListener('click', event => {
      const button = event.target.closest('button');
      if (!button) return;
      const index = stages.findIndex(stage => stage.checked);
      const next = stages[(index + Number(button.value)) % stages.length];
      next.checked = true;
      next.focus({ preventScroll: true });
    });
  }
})();
