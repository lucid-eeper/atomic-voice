(function () {
  function makeStrong(label) {
    const s = document.createElement('strong');
    s.textContent = label;
    return s;
  }

  fetch('/latest.json', { cache: 'no-cache' })
    .then((r) => {
      if (!r.ok) throw new Error('HTTP ' + r.status);
      return r.json();
    })
    .then((m) => {
      const meta = document.getElementById('meta');
      meta.textContent = '';

      const row1 = document.createElement('div');
      row1.appendChild(makeStrong('VERSION: '));
      const ver = document.createElement('span');
      ver.className = 'ok';
      ver.textContent = 'v' + (m.version || '') + ' BETA';
      row1.appendChild(ver);
      row1.appendChild(document.createTextNode('  |  '));
      row1.appendChild(makeStrong('SIZE: '));
      const mb = m.size ? (m.size / (1024 * 1024)).toFixed(2) + ' MB' : 'Unknown';
      row1.appendChild(document.createTextNode(mb));
      meta.appendChild(row1);

      const row2 = document.createElement('div');
      row2.appendChild(makeStrong('NOTES: '));
      row2.appendChild(document.createTextNode(m.notes || 'Latest release'));
      meta.appendChild(row2);

      const row3 = document.createElement('div');
      row3.className = 'sha';
      row3.appendChild(makeStrong('SHA-256: '));
      row3.appendChild(document.createTextNode(m.sha256 || ''));
      meta.appendChild(row3);
    })
    .catch(() => {
      document.getElementById('meta').textContent = 'Release info could not be loaded. Try again in a minute.';
    });

  fetch('/changelog.json', { cache: 'no-cache' })
    .then((r) => {
      if (!r.ok) throw new Error('HTTP ' + r.status);
      return r.json();
    })
    .then((list) => {
      const container = document.getElementById('changelog');
      container.textContent = '';
      if (!Array.isArray(list) || list.length === 0) {
        container.textContent = 'No changelog entries yet.';
        return;
      }
      list.forEach((rel, idx) => {
        const art = document.createElement('article');
        art.className = idx === 0 ? 'release latest' : 'release';

        const head = document.createElement('div');
        head.className = 'rel-head';

        const ver = document.createElement('span');
        ver.className = 'rel-ver';
        ver.textContent = rel.version || '';
        head.appendChild(ver);

        if (idx === 0) {
          const badge = document.createElement('span');
          badge.className = 'rel-badge';
          badge.textContent = 'LATEST';
          head.appendChild(badge);
        }

        if (rel.title) {
          const title = document.createElement('span');
          title.className = 'rel-title';
          title.textContent = rel.title;
          head.appendChild(title);
        }
        art.appendChild(head);

        if (Array.isArray(rel.items) && rel.items.length > 0) {
          const ul = document.createElement('ul');
          rel.items.forEach((item) => {
            const li = document.createElement('li');
            li.textContent = item;
            ul.appendChild(li);
          });
          art.appendChild(ul);
        }
        container.appendChild(art);
      });
    })
    .catch(() => {
      document.getElementById('changelog').textContent = 'Could not load changelog.';
    });
})();
