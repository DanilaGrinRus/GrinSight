(() => {
  const section = document.querySelector('#stories');
  if (!section) return;
  const viewer = document.querySelector('#viewer');
  const box = viewer.querySelector('.media');
  const groups = [...section.querySelectorAll('.story-grid')];
  const switches = [...section.querySelectorAll('.story-toggle button')];
  const ru = document.documentElement.lang === 'ru';
  const share = section.querySelector('.film-share');
  if (share) {
    const caption = share.textContent;
    let reset;
    share.addEventListener('click', async event => {
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || event.button) return;
      event.preventDefault();
      clearTimeout(reset);
      try {
        await navigator.clipboard.writeText(share.href);
        share.textContent = ru ? 'Ссылка скопирована' : 'Link copied';
        reset = setTimeout(() => { share.textContent = caption; }, 2200);
      } catch {
        window.prompt(ru ? 'Скопируйте ссылку' : 'Copy this link', share.href);
      }
    });
  }
  const select = index => {
    switches.forEach((btn,i) => btn.setAttribute('aria-pressed', String(index === i)));
    groups.forEach((panel,i) => panel.hidden = index !== i);
  };
  const toggle = section.querySelector('.story-toggle');
  if (toggle) toggle.hidden = false;
  switches.forEach((btn,i) => btn.onclick = () => select(i));
  if (switches.length) select(0);
  if (typeof viewer.showModal !== 'function') return;
  // The standalone /stories/ page shares the player but has no screenshot gallery.
  if (!document.querySelector('#views')) {
    viewer.querySelector('.dismiss').onclick = () => viewer.close();
    viewer.addEventListener('click', event => {
      if (event.target === viewer) viewer.close();
    });
    viewer.addEventListener('close', () => box.replaceChildren());
  }
  let active, origin;
  const audio = ru ? 'ru' : 'en';
  const languages = {ru:'Русский', en:'English', zh:'简体中文', ja:'日本語', ko:'한국어', de:'Deutsch', fr:'Français'};
  const captionLabel = ru ? 'Субтитры' : 'Subtitles';
  const preference = 'grinsight.stories.subtitles';
  let choice = 'off';
  try {
    const saved = localStorage.getItem(preference) || localStorage.getItem('grinsight.lesson.subtitles');
    if (saved && Object.hasOwn(languages,saved)) choice = saved;
  } catch {}
  function makePicker(compact) {
    const label = document.createElement('label');
    label.className = 'film-cc';
    const caption = document.createElement('span');
    caption.textContent = compact ? 'CC' : captionLabel;
    const picker = document.createElement('select');
    picker.setAttribute('aria-label',captionLabel);
    picker.add(new Option(ru ? 'Выкл.' : 'Off','off'));
    for (const [code,name] of Object.entries(languages)) {
      const option = new Option(name,code);
      option.lang = code;
      picker.add(option);
    }
    picker.value = choice;
    picker.onchange = () => {
      remember(picker.value);
      if (active) applyCaptions(active);
    };
    label.append(caption,picker);
    return label;
  }
  function remember(value) {
    choice = value;
    for (const picker of document.querySelectorAll('.film-cc select')) picker.value = value;
    try { localStorage.setItem(preference,value); } catch {}
  }
  function applyCaptions(player) {
    const message = box.querySelector('.film-alert');
    if (message) message.hidden = true;
    for (const track of player.querySelectorAll('track')) {
      track.track.mode = track.srclang === choice ? 'showing' : 'disabled';
    }
  }
  section.querySelector('.story-intro .btn').after(makePicker(false));
  const cleanup = () => {
    if (!active) return;
    const old = active;
    active = undefined;
    old.pause();
    old.removeAttribute('src');
    old.replaceChildren();
    old.load();
  };
  viewer.addEventListener('close', () => {
    if (!viewer.classList.contains('film-modal')) return;
    cleanup();
    viewer.classList.remove('film-modal');
    if (origin) origin.focus({preventScroll:true});
    origin = undefined;
  });
  function play(anchor, start = 0) {
    cleanup();
    document.querySelectorAll('video').forEach(v => v.pause());
    const title = document.createElement('div');
    title.className = 'film-title';
    const name = document.createElement('span');
    name.textContent = name.title = anchor.dataset.title;
    title.append(name,makePicker(true));
    const player = document.createElement('video');
    active = player;
    player.className = 'story-player';
    player.setAttribute('aria-label', anchor.dataset.title);
    player.controls = player.playsInline = true;
    player.setAttribute('webkit-playsinline', '');
    player.preload = 'auto';
    player.poster = anchor.dataset.poster;
    const source = document.createElement('source');
    source.type = 'video/mp4';
    source.src = anchor.href;
    const alert = document.createElement('div');
    alert.className = 'film-alert';
    alert.setAttribute('role','status');
    alert.hidden = true;
    for (const [code,label] of Object.entries(languages)) {
      const captions = document.createElement('track');
      captions.kind = 'subtitles';
      captions.srclang = code;
      captions.label = label;
      captions.default = code === choice;
      captions.src = code === audio ? anchor.dataset.track :
        anchor.dataset.track.replace(/\.vtt(?=\?|$)/, '.' + code + '.vtt');
      captions.onerror = () => {
        if (active !== player || choice !== code) return;
        alert.textContent = ru ? 'Не удалось загрузить субтитры' : 'Subtitles could not be loaded';
        alert.hidden = false;
      };
      player.append(captions);
    }
    const bar = document.createElement('div');
    bar.className = 'film-bar';
    const file = document.createElement('a');
    file.href = start ? anchor.href + '#t=' + start : anchor.href;
    file.textContent = 'MP4 ↗';
    file.target = '_blank';
    file.rel = 'noopener';
    bar.append(file);
    let next = anchor.closest('.story-grid') ? anchor.nextElementSibling : null;
    if (section.classList.contains('academy')) {
      const episodes = [...section.querySelectorAll('.story-tile')];
      const index = Math.max(0, episodes.indexOf(anchor));
      next = episodes[index + 1];
    }
    if (next) {
      const button = document.createElement('button');
      button.type = 'button';
      button.textContent = ru ? 'Следующая серия →' : 'Next episode →';
      button.onclick = () => play(next);
      bar.append(button);
    }
    const appleTouch = /iPhone|iPad|iPod/.test(navigator.userAgent) ||
      (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
    let started = false;
    let manual = false;
    file.addEventListener('click', () => { manual = true; });
    function failed() {
      if (active !== player || !viewer.open || manual) return;
      // Only switch to the native player during startup, never during a film.
      if (appleTouch && !started) {
        cleanup();
        viewer.close();
        location.assign(file.href);
        return;
      }
      file.textContent = ru ? 'Открыть видео ↗' : 'Open video ↗';
      file.classList.add('film-direct');
    }
    source.addEventListener('error', failed);
    player.addEventListener('error', event => {
      if (event.target === player) failed();
    });
    player.addEventListener('playing', () => {
      started = true;
      file.textContent = 'MP4 ↗';
      file.classList.remove('film-direct');
    }, {once:true});
    box.replaceChildren(title, player, bar, alert);
    // Some browsers pick the system language while loading the new source.
    let ready = false;
    player.addEventListener('loadedmetadata', () => {
      if (active !== player) return;
      if (start > 0 && start < player.duration) player.currentTime = start;
      applyCaptions(player);
      ready = true;
    }, {once:true});
    player.textTracks.addEventListener('change', () => {
      if (active !== player || !ready) return;
      const visible = [...player.textTracks].find(t => t.kind === 'subtitles' && t.mode === 'showing');
      const value = visible ? visible.language : 'off';
      if (value !== choice) {
        alert.hidden = true;
        remember(value);
      }
    });
    viewer.classList.add('film-modal');
    if (!viewer.open) viewer.showModal();
    else viewer.querySelector('.dismiss').focus({preventScroll:true});
    // Keep load and play in the original tap, with the video already visible.
    player.prepend(source);
    player.load();
    applyCaptions(player);
    try {
      player.play()?.catch(error => {
        if (error?.name !== 'AbortError' || player.error ||
            player.networkState === player.NETWORK_NO_SOURCE) failed();
      });
    } catch {
      failed();
    }
  }
  for (const anchor of section.querySelectorAll('a[data-track], .grin-parts a[data-start]')) {
    anchor.addEventListener('click', event => {
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button) return;
      event.preventDefault();
      origin = anchor;
      if (anchor.hasAttribute('data-start')) {
        play(section.querySelector('.story-intro .btn'), Number(anchor.dataset.start));
      } else {
        play(anchor);
      }
    });
  }
})();
