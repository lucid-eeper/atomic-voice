(function () {
  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  function getJson(url) {
    return fetch(url, { cache: 'no-cache' }).then((r) => {
      if (!r.ok) throw new Error('HTTP ' + r.status);
      return r.json();
    });
  }

  // Pinned scroll story: on wide screens the hero, features and setup stay in place while
  // scrolling swaps and zooms what is inside them. Phones, reduced motion and no JavaScript
  // get the plain stacked page.
  const root = document.documentElement;
  const calmQuery = window.matchMedia('(prefers-reduced-motion: reduce)');
  const wideQuery = window.matchMedia('(min-width: 961px) and (min-height: 600px)');
  const hero = document.querySelector('.hero');
  const story = document.querySelector('.story');
  const setup = document.querySelector('.setup');
  const steps = story ? [...story.querySelectorAll('.step')] : [];
  const tabs = story ? [...story.querySelectorAll('.story-index a')] : [];
  const cards = setup ? [...setup.querySelectorAll('.steps > li')] : [];
  let on = false;
  let ticking = false;

  // 0 when the section's top reaches the top of the screen, 1 when its pinned run ends.
  function progress(sec) {
    const r = sec.getBoundingClientRect();
    const run = sec.offsetHeight - (window.innerHeight - 65);
    if (run <= 0) return 0;
    return Math.min(1, Math.max(0, (65 - r.top) / run));
  }

  function update() {
    ticking = false;
    if (!on) return;
    if (hero) hero.style.setProperty('--p', progress(hero).toFixed(4));
    if (steps.length) {
      const p = progress(story) * steps.length;
      const idx = Math.min(steps.length - 1, Math.floor(p));
      steps.forEach((st, i) => {
        st.classList.toggle('on', i === idx);
        st.classList.toggle('past', i < idx);
        st.setAttribute('aria-hidden', i === idx ? 'false' : 'true');
      });
      tabs.forEach((t, i) => t.classList.toggle('on', i === idx));
    }
    if (cards.length) {
      const p = progress(setup) * (cards.length + 0.5);
      cards.forEach((c, i) => {
        c.classList.toggle('on', p >= i);
        c.classList.toggle('now', p >= i && p < i + 1);
      });
    }
  }
  function queue() {
    if (!ticking) {
      ticking = true;
      requestAnimationFrame(update);
    }
  }
  // Every step's text must be readable without being cut off by the screen's lower edge.
  function stepsFit() {
    return steps.every((st) => {
      const copy = st.querySelector('.copy');
      const top = parseFloat(getComputedStyle(st).paddingTop) || 0;
      return !copy || copy.offsetHeight <= window.innerHeight - 65 - top - 20;
    });
  }
  function setMode() {
    let want = wideQuery.matches && !calmQuery.matches;
    if (want) {
      root.classList.add('story-on');
      want = stepsFit();
    }
    if (want === on) {
      root.classList.toggle('story-on', on);
      return;
    }
    on = want;
    root.classList.toggle('story-on', on);
    if (!on) {
      steps.forEach((st) => { st.classList.remove('on', 'past'); st.removeAttribute('aria-hidden'); });
      cards.forEach((c) => c.classList.remove('on', 'now'));
      if (hero) hero.style.removeProperty('--p');
    }
    queue();
  }
  // Inside the chain: load the 3D scene only when WebGL works, and only as the section gets near.
  const build = document.querySelector('.build');
  if (build) {
    let gl = null;
    try { gl = document.createElement('canvas').getContext('webgl2'); } catch (e) { gl = null; }
    if (gl) {
      const pin = () => root.classList.toggle('build-pin', wideQuery.matches && !calmQuery.matches);
      pin();
      wideQuery.addEventListener('change', pin);
      calmQuery.addEventListener('change', pin);
      const load = () => {
        const s = document.createElement('script');
        s.src = '/build3d.js?v=2026-12-25b';
        s.async = true;
        s.onerror = () => { build.classList.add('no-3d'); };
        document.head.appendChild(s);
      };
      const near = new IntersectionObserver((entries) => {
        if (entries.some((e) => e.isIntersecting)) { near.disconnect(); load(); }
      }, { rootMargin: '150% 0px' });
      near.observe(build);
    }
  }
  if (story) story.style.setProperty('--n', String(steps.length || 1));
  setMode();
  wideQuery.addEventListener('change', setMode);
  calmQuery.addEventListener('change', setMode);
  window.addEventListener('scroll', queue, { passive: true });
  window.addEventListener('resize', () => { setMode(); queue(); });
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(setMode);

  // The feature tabs scroll to the place in the story where that step shows.
  tabs.forEach((t, i) => {
    t.addEventListener('click', (e) => {
      if (!on) return;
      e.preventDefault();
      const run = story.offsetHeight - (window.innerHeight - 65);
      const y = story.getBoundingClientRect().top + window.scrollY - 65 + run * ((i + 0.35) / steps.length);
      window.scrollTo({ top: y, behavior: 'smooth' });
    });
  });
  // Keyboard users tabbing into a hidden step jump the story to it.
  steps.forEach((st, i) => {
    st.addEventListener('focusin', () => {
      if (on && !st.classList.contains('on')) tabs[i] && tabs[i].click();
    });
  });

  // Latest release line under the hero, and the full installer's size and checksum.
  const meta = document.getElementById('meta');
  const fullSize = document.getElementById('full-size');
  const fullSha = document.getElementById('full-sha');
  if (meta || fullSize) {
    getJson('/latest.json')
      .then((m) => {
        const mb = m.size ? (m.size / (1024 * 1024)).toFixed(1) + ' MB' : '';
        if (meta) {
          meta.textContent = '';
          const line = el('span');
          line.appendChild(document.createTextNode('Latest release '));
          line.appendChild(el('span', 'ver', 'v' + (m.version || '') + ' beta'));
          line.appendChild(document.createTextNode(' · '));
          const link = el('a', null, "What's new");
          link.href = '/changelog.html';
          line.appendChild(link);
          line.appendChild(document.createTextNode(' · '));
          const off = el('a', null, 'How to install');
          off.href = '#download';
          line.appendChild(off);
          meta.appendChild(line);
        }
        if (fullSize && mb) fullSize.textContent = mb + ', the whole app in one file';
        if (fullSha && m.sha256) {
          fullSha.querySelector('.sha').textContent = m.sha256;
          fullSha.hidden = false;
        }
      })
      .catch(() => {
        if (meta) meta.textContent = 'Release info could not be loaded. Try again in a minute.';
      });
  }

  // Changelog page: every release, newest first.
  function release(rel, isLatest) {
    const art = el('article', 'rel');
    const ver = el('div', 'rel-ver', rel.version || '');
    if (isLatest) ver.appendChild(el('span', 'rel-badge', 'LATEST'));
    art.appendChild(ver);
    const body = el('div');
    if (rel.title) body.appendChild(el('h2', 'rel-title', rel.title));
    if (Array.isArray(rel.items) && rel.items.length > 0) {
      const ul = el('ul');
      rel.items.forEach((item) => ul.appendChild(el('li', null, item)));
      body.appendChild(ul);
    }
    art.appendChild(body);
    return art;
  }

  const box = document.getElementById('releases');
  if (box) {
    getJson('/changelog.json')
      .then((list) => {
        box.textContent = '';
        if (!Array.isArray(list) || list.length === 0) {
          box.textContent = 'No changelog entries yet.';
          return;
        }
        const lede = document.getElementById('log-lede');
        if (lede) lede.textContent = 'All ' + list.length + ' Atomic Voice releases, newest first.';
        const arts = list.map((rel, i) => release(rel, i === 0));
        arts.forEach((a) => box.appendChild(a));
      })
      .catch(() => {
        box.textContent = 'Could not load the changelog.';
      });
  }
})();
