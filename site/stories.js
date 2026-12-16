(() => {
  const section = document.querySelector('#stories');
  if (!section) return;
  const viewer = document.querySelector('#viewer');
  const box = viewer.querySelector('.media');
  const groups = [...section.querySelectorAll('.story-grid')];
  const switches = [...section.querySelectorAll('.story-toggle button')];
  const ru = document.documentElement.lang === 'ru';
  const select = index => {
    switches.forEach((btn,i) => btn.setAttribute('aria-pressed', String(index === i)));
    groups.forEach((panel,i) => panel.hidden = index !== i);
  };
  section.querySelector('.story-toggle').hidden = false;
  switches.forEach((btn,i) => btn.onclick = () => select(i));
  select(0);
  if (typeof viewer.showModal !== 'function') return;
  let active, origin;
  const cleanup = () => {
    if (!active) return;
    active.pause();
    active.removeAttribute('src');
    active.replaceChildren();
    active.load();
    active = undefined;
  };
  viewer.addEventListener('close', () => {
    if (!viewer.classList.contains('film-modal')) return;
    cleanup();
    viewer.classList.remove('film-modal');
    if (origin) origin.focus({preventScroll:true});
    origin = undefined;
  });
  function play(anchor) {
    cleanup();
    document.querySelectorAll('video').forEach(v => v.pause());
    const title = document.createElement('div');
    title.className = 'film-title';
    title.textContent = anchor.dataset.title;
    const player = document.createElement('video');
    active = player;
    player.className = 'story-player';
    player.setAttribute('aria-label', title.textContent);
    player.controls = player.playsInline = true;
    player.preload = 'none';
    player.poster = anchor.dataset.poster;
    player.src = anchor.href;
    const captions = document.createElement('track');
    captions.kind = 'subtitles';
    captions.srclang = ru ? 'ru' : 'en';
    captions.label = ru ? 'Русский' : 'English';
    captions.src = anchor.dataset.track;
    player.append(captions);
    const bar = document.createElement('div');
    bar.className = 'film-bar';
    const file = document.createElement('a');
    file.href = anchor.href;
    file.textContent = 'MP4 ↗';
    file.target = '_blank';
    file.rel = 'noopener';
    bar.append(file);
    const next = anchor.closest('.story-grid') ? anchor.nextElementSibling : null;
    if (next) {
      const button = document.createElement('button');
      button.type = 'button';
      button.textContent = ru ? 'Следующая серия →' : 'Next episode →';
      button.onclick = () => play(next);
      bar.append(button);
    }
    box.replaceChildren(title, player, bar);
    viewer.classList.add('film-modal');
    if (!viewer.open) viewer.showModal();
    else viewer.querySelector('.dismiss').focus({preventScroll:true});
    player.play().catch(() => {});
  }
  for (const anchor of section.querySelectorAll('a[data-track]')) {
    anchor.addEventListener('click', event => {
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button) return;
      event.preventDefault();
      origin = anchor;
      play(anchor);
    });
  }
})();
