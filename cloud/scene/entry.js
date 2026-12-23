import { mount } from './build3d.js';
function start() {
  const section = document.querySelector('.build');
  if (!section) return;
  const canvas = section.querySelector('.build-canvas');
  const go = () => {
    const ok = mount({
      canvas,
      section,
      captions: [...section.querySelectorAll('.build-steps > li')],
      counter: section.querySelector('.build-count'),
      ticks: [...section.querySelectorAll('.build-ticks > span')],
    });
    document.documentElement.classList.toggle('build-3d', !!ok);
    if (!ok) section.classList.add('no-3d');
  };
  // Draw the labels in IBM Plex Mono once it has loaded.
  const f = document.fonts;
  if (f && f.load) Promise.all([f.load('500 40px "IBM Plex Mono"')]).then(go, go); else go();
}
if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start); else start();
