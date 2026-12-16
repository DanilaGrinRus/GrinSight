(() => {
  const root = document.getElementById('video');
  if (!root || !root.querySelector('.gs-library')) return;
  const $ = s => root.querySelector(s);
  const video = $('video'), picker = $('.gs-captions'), status = $('.gs-current');
  const list = $('.gs-list'), search = $('input[type=search]'), full = $('.gs-all');
  const previous = $('.gs-prev'), next = $('.gs-next'), link = $('.gs-link');
  const rows = [...list.querySelectorAll('button')];
  const lessons = rows.map(el => ({el, title:el.querySelector('b').textContent,
    id:el.dataset.slug, start:+el.dataset.start/24, end:+el.dataset.end/24}));
  const ru = document.documentElement.lang === 'ru';
  const tracks = [...video.querySelectorAll('track')];
  const key = 'grinsight.lesson.subtitles';
  let preference;
  try { preference = localStorage.getItem(key); } catch {}
  if (!preference) {
    const language = (navigator.language || '').split('-')[0];
    preference = language !== document.documentElement.lang && tracks.some(t => t.srclang === language) ? language : 'off';
  }
  if (window.guideVtt) {
    for (const t of tracks) t.src = URL.createObjectURL(new Blob([window.guideVtt[t.srclang]],{type:'text/vtt'}));
  }
  function remember(value) {
    picker.value = value;
    try { localStorage.setItem(key,value); } catch {}
  }
  function setCaptions(value) {
    for (const t of tracks) t.track.mode = t.srclang === value ? 'showing' : 'disabled';
    picker.value = value;
  }
  setCaptions(preference);
  picker.onchange = () => { remember(picker.value); setCaptions(picker.value); };
  video.textTracks.addEventListener('change', () => {
    const active = tracks.find(t => t.track.mode === 'showing');
    if (active || picker.value !== 'off') remember(active ? active.srclang : 'off');
  });
  for (const t of tracks) t.addEventListener('error', () => {
    if (picker.value === t.srclang) $('.gs-error').textContent = ru ? 'Не удалось загрузить субтитры.' : 'Unable to load subtitles.';
  });
  for (const t of tracks) t.addEventListener('load', () => { $('.gs-error').textContent = ''; });
  let selected = -1, current = -1, finished = false, timer;
  function show(i) {
    if (i === current) return;
    if (current >= 0) rows[current].removeAttribute('aria-current');
    current = i;
    const item = lessons[i];
    item.el.setAttribute('aria-current','true');
    status.textContent = String(i+1).padStart(2,'0') + '  ·  ' + item.title;
    previous.disabled = i === 0;
    next.disabled = i === lessons.length - 1;
    link.href = '#lesson-' + item.id;
    if (!search.value && !list.matches(':hover,:focus-within')) {
      const top = item.el.offsetTop;
      if (top < list.scrollTop || top + item.el.offsetHeight > list.scrollTop + list.clientHeight)
        list.scrollTop = Math.max(0,top - 10);
    }
  }
  function select(i, play, update = true) {
    clearTimeout(timer);
    selected = i;
    finished = false;
    full.setAttribute('aria-pressed',String(i === -1));
    const lesson = lessons[i];
    show(lesson ? i : 0);
    const hash = lesson ? '#lesson-' + lesson.id : '#video';
    if (update) { try { history.replaceState(null,'', hash); } catch {} }
    const start = lesson ? lesson.start : 0;
    if (video.readyState === 0) {
      video.preload = 'auto';
      video.load();
    }
    video.currentTime = start;
    if (play) video.play().catch(() => {});
    else video.pause();
    if (video.getBoundingClientRect().top < -20 || !play) video.scrollIntoView({block:'start'});
  }
  function update() {
    clearTimeout(timer);
    const t = video.currentTime;
    if (video.seeking || video.readyState === 0) return;
    if (selected < 0) {
      const i = lessons.findIndex(c => c.end > t);
      show(i < 0 ? lessons.length-1 : i);
      return;
    }
    const item = lessons[selected];
    if (finished) return;
    if (t >= item.end - 0.045) {
      finished = true;
      video.pause();
      video.currentTime = item.end - .125;
    } else if (!video.paused) {
      timer = setTimeout(update, Math.max(25, (item.end - t - .04)*1000/video.playbackRate));
    }
  }
  video.addEventListener('play', () => {
    if (selected >= 0 && finished) {
      finished = false;
      video.currentTime = lessons[selected].start;
    }
    update();
  });
  video.addEventListener('seeking', () => {
    if (selected < 0) return;
    const t = video.currentTime, item = lessons[selected];
    if (finished && Math.abs(t-item.end+.125)<.04) return;
    finished = false;
    if (t < item.start-.03 || t >= item.end) {
      selected = -1;
      full.setAttribute('aria-pressed','true');
      try { history.replaceState(null,'','#video'); } catch {}
    }
  });
  for (const event of ['seeked','timeupdate','ratechange','loadedmetadata','playing']) video.addEventListener(event,update);
  for (const [i,el] of rows.entries()) el.onclick = () => select(i,true);
  previous.onclick = () => select(current-1,true);
  next.onclick = () => select(current+1,true);
  full.onclick = () => select(-1,true);
  link.onclick = async e => {
    e.preventDefault();
    try {
      await navigator.clipboard.writeText(link.href);
      link.textContent = ru ? 'Скопировано' : 'Copied';
      setTimeout(() => { link.textContent = ru ? 'Ссылка на урок' : 'Copy link'; },1600);
    } catch { location.hash = link.hash; }
  };
  const normalize = s => s.toLowerCase().replaceAll('ё','е').trim();
  search.oninput = () => {
    const words = normalize(search.value).split(/\s+/);
    for (const r of rows) r.hidden = !words.every(w => normalize(r.textContent + ' ' + r.dataset.tags).includes(w));
    $('.gs-empty').hidden = rows.some(r => !r.hidden);
    list.scrollTop = 0;
  };
  $('.gs-library').hidden = $('.gs-tools').hidden = false;
  function deepLink() {
    const i = lessons.findIndex(l => location.hash === '#lesson-'+l.id);
    if (i >= 0) select(i,false,false);
    else if (location.hash === '#video' && selected >= 0) select(-1,false,false);
  }
  show(0);
  window.addEventListener('hashchange',deepLink);
  deepLink();
})();
