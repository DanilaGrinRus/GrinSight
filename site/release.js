// Keep the static release usable without GitHub's API. Switch the download
// section only when a newer stable release has every file linked by the page.
(function () {
  'use strict';
  var REPO = 'DanilaGrinRus/GrinSight';
  var REPOSITORY = 'https://github.com/' + REPO;
  var API = 'https://api.github.com/repos/' + REPO + '/releases/latest';
  var CACHE_KEY = 'gs-latest-release';
  var CACHE_MS = 10 * 60 * 1000;
  var meta = document.querySelector('meta[name="gs-version"]');
  var baked = meta ? meta.getAttribute('content') : null;
  if (!baked) return;
  var ru = (document.documentElement.lang || '').indexOf('ru') === 0;

  function cached() {
    try {
      var c = JSON.parse(sessionStorage.getItem(CACHE_KEY) || 'null');
      if (c && Date.now() - c.at < CACHE_MS) return c.data;
    } catch (e) { /* storage unavailable */ }
    return null;
  }

  function remember(data) {
    try {
      sessionStorage.setItem(CACHE_KEY, JSON.stringify({ at: Date.now(), data: data }));
    } catch (e) { /* storage unavailable */ }
  }

  function load() {
    var c = cached();
    if (c) return Promise.resolve(c);
    return fetch(API, { headers: { Accept: 'application/vnd.github+json' } })
      .then(function (r) {
        if (!r.ok) throw new Error('HTTP ' + r.status);
        return r.json();
      })
      .then(function (j) {
        var data = {
          tag: j.tag_name,
          url: j.html_url,
          assets: (j.assets || []).map(function (a) {
            return { name: a.name, url: a.browser_download_url, size: a.size, digest: a.digest || null };
          })
        };
        remember(data);
        return data;
      });
  }

  function newer(a, b) {
    var tag = /^(\d+)\.(\d+)\.(\d+)([A-Z]?)$/;
    var x = tag.exec(a), y = tag.exec(b);
    if (!x || !y) return false;
    for (var i = 1; i <= 3; i++) {
      var left = Number(x[i]), right = Number(y[i]);
      if (left !== right) return left > right;
    }
    return x[4] > y[4];
  }

  function mb(bytes) {
    var v = (bytes / 1048576).toFixed(1);
    return ru ? v.replace('.', ',') + ' МБ' : v + ' MB';
  }

  function shortHash(digest) {
    var h = String(digest).replace(/^sha256:/, '');
    return /^[0-9a-f]{64}$/.test(h) ? 'sha256 ' + h.slice(0, 8) + '…' + h.slice(-6) : null;
  }

  function apply(rel) {
    var ver = String(rel.tag || '').replace(/^v/, '');
    if (!newer(ver, baked) || !Array.isArray(rel.assets)) return;

    var releaseUrl = REPOSITORY + '/releases/tag/v' + ver;
    var downloadBase = REPOSITORY + '/releases/download/v' + ver + '/';
    if (rel.url !== releaseUrl) return;

    var byName = new Map(rel.assets.map(function (asset) { return [asset.name, asset]; }));
    var links = document.querySelectorAll('#download a[href*="/releases/download/"]');
    if (!links.length) return;
    var assetFor = new Map();
    for (var i = 0; i < links.length; i++) {
      var link = links[i];
      var match = link.getAttribute('href').match(/\/releases\/download\/v[^/]+\/(.+)$/);
      if (!match) return;
      var name = decodeURIComponent(match[1]).replace(baked, ver);
      var asset = byName.get(name);
      if (!asset || asset.url !== downloadBase + name) return;
      assetFor.set(link, asset);
    }

    assetFor.forEach(function (asset, link) { link.setAttribute('href', asset.url); });
    document.querySelectorAll('#download a[href*="/releases/tag/"]').forEach(function (link) {
      link.setAttribute('href', releaseUrl);
    });
    document.querySelectorAll('[data-release-source]').forEach(function (link) {
      link.setAttribute('href', REPOSITORY + '/archive/refs/tags/v' + ver + '.zip');
    });

    document.querySelectorAll('.file-meta').forEach(function (fm) {
      var card = fm.parentElement, link = card && card.querySelector('a[href]');
      var asset = link && assetFor.get(link);
      if (!asset) return;
      var size = fm.querySelector('span');
      if (size) size.textContent = mb(asset.size);
      var hash = fm.querySelector('.hash');
      if (hash) {
        hash.textContent = (asset.digest && shortHash(asset.digest)) ||
          (ru ? 'sha256 — в SHA256SUMS.txt' : 'sha256 — see SHA256SUMS.txt');
      }
    });

    document.querySelectorAll('[data-release-version]').forEach(function (el) {
      el.textContent = el.textContent.replace(baked, ver);
    });
    document.title = document.title.replace(baked, ver);
    document.querySelectorAll('meta[name="description"],meta[property="og:title"],meta[property="og:description"]').forEach(function (el) {
      el.setAttribute('content', el.getAttribute('content').replace(baked, ver));
    });
    meta.setAttribute('content', ver);
  }

  function start() { load().then(apply).catch(function () { /* keep the static release */ }); }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
  else start();
})();
