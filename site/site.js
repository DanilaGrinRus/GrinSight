(() => {
  'use strict';
  const one = (s) => document.querySelector(s);
  const all = (s) => Array.from(document.querySelectorAll(s));
  const ru = document.documentElement.lang === 'ru';
  const text = (r, e) => ru ? r : e;
  const menu = one('#menu'), links = one('#links');
  const toggle = one('#toggle'), choices = one('#choices');

  menu.hidden = false;
  function menus(nav, os) {
    menu.setAttribute('aria-expanded', String(nav));
    links.classList.toggle('open', nav);
    toggle.setAttribute('aria-expanded', String(os));
    choices.hidden = !os;
  }
  document.addEventListener('click', (e) => {
    menus(menu.contains(e.target) && !links.classList.contains('open'),
      toggle.contains(e.target) && choices.hidden);
    if (menu.contains(e.target) && links.classList.contains('open') && e.detail === 0) {
      links.querySelector('a').focus();
    }
  });
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    if (!choices.hidden) toggle.focus();
    if (links.classList.contains('open')) menu.focus();
    menus(false, false);
  });
  document.addEventListener('focusin', (e) => {
    if (!e.target.closest('.nav-in, .split')) menus(false, false);
  });

  const platforms = all('.platform');
  const devices = all('[data-device]');
  function select(i) {
    platforms.forEach((p, n) => { p.hidden = i !== n; });
    devices.forEach((b, n) => b.setAttribute('aria-pressed', String(i === n)));
  }
  const ua = navigator.userAgent;
  const current = /Android/i.test(ua) ? 3 : /Windows NT/i.test(ua) ? 0 :
    /iPhone|iPad|iPod/i.test(ua) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1) ? -1 :
    /Macintosh/i.test(ua) ? 1 : /Linux/i.test(ua) ? 2 : -1;
  devices.forEach((b, i) => b.addEventListener('click', () => select(i)));
  all('[data-os]').forEach((a) => a.addEventListener('click', () => {
    const i = Number(a.dataset.os);
    select(i);
    devices[i].focus({ preventScroll: true });
  }));
  one('.os-pick').hidden = false;
  select(Math.max(0, current));
  toggle.hidden = false;
  const quick = one('#quick');
  function syncDownload() {
    if (current < 0) return;
    const os = ['Windows', 'macOS', 'Linux', 'Android'][current];
    if (current === 0) {
      quick.href = platforms[0].querySelector('.asset').href;
    } else {
      // Show architecture and distro choices before starting a download.
      quick.onclick = () => select(current);
    }
    quick.querySelector('span').textContent = text('Скачать для ', 'Download for ') + os;
  }
  syncDownload();
  document.addEventListener('releasechange', syncDownload);

  const views = all('[data-view]');
  function showView(id) {
    views.forEach((b) => {
      const active = id === b.dataset.view;
      b.setAttribute('aria-pressed', String(active));
      one('#screen-' + b.dataset.view).hidden = !active;
    });
  }
  views.forEach(b => b.addEventListener('click', () => showView(b.dataset.view)));
  one('.switches').hidden = false;
  showView(current === 3 ? 'phone' : 'flow');

  const viewer = one('#viewer'), media = one('.media');
  if (typeof viewer.showModal === 'function') {
    function open(element) {
      media.replaceChildren(element);
      viewer.showModal();
    }
    one('.dismiss').onclick = () => viewer.close();
    viewer.addEventListener('click', e => { if (e.target === viewer) viewer.close(); });
    viewer.addEventListener('close', () => {
      media.querySelector('video')?.pause();
      media.replaceChildren();
    });
    all('.enlarge').forEach(b => b.addEventListener('click', () => {
      open(b.querySelector('img').cloneNode());
    }));
    one('.watch').addEventListener('click', (e) => {
      e.preventDefault();
      const video = one('.videos video').cloneNode(true);
      all('video').forEach(v => v.pause());
      open(video);
      video.play().catch(() => { /* controls remain available */ });
    });
    all('.videos video').forEach(v => v.addEventListener('play', () => {
      all('.videos video').forEach(other => { if (other !== v) other.pause(); });
    }));
  } else {
    all('.enlarge').forEach(b => b.onclick = () => { location.href = b.querySelector('img').src; });
  }

  // Compare locally only against the bundled, independently verified release manifest.
  const input = one('#verify'), result = one('#result');
  let request = 0;
  function resetCheck() {
    ++request;
    result.textContent = '';
    input.value = '';
    const available = !!window.crypto?.subtle && !!one('.asset[data-sha]');
    one('#manual-check').hidden = available;
    one('#local-check').hidden = !available;
    one('#check-action').hidden = !available;
  }
  resetCheck();
  document.addEventListener('releasechange', resetCheck);
  input.addEventListener('change', async () => {
    const file = input.files[0];
    if (!file) return;
    const seq = ++request;
    result.dataset.state = '';
    if (file.size > 180 * 1024 * 1024 || file.size === 0) {
      result.textContent = text('Выберите непустой пакет до 180 МБ.', 'Select a nonempty package up to 180 MB.');
      return;
    }
    result.textContent = text('Вычисляем SHA-256…', 'Calculating SHA-256…');
    try {
      const digest = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
      if (seq !== request) return;
      const hex = Array.from(new Uint8Array(digest), n => n.toString(16).padStart(2, '0')).join('');
      const match = all('.asset').find(a => a.dataset.sha === hex);
      const expected = match && decodeURIComponent(match.href.split('/').pop());
      result.dataset.state = match ? 'ok' : 'fail';
      result.textContent = match
        ? text('SHA-256 совпадает с файлом ', 'SHA-256 matches ') + expected
        : text('Совпадения в этом выпуске нет. Проверьте версию и источник файла.', 'No match in this release. Check the file version and source.');
    } catch {
      if (request === seq) result.textContent = text('Не удалось прочитать файл.', 'Could not read this file.');
    }
  });
})();
