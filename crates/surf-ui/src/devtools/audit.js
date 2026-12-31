// What is wrong with the page, and how fast it was: run in it by the Audit
// panel. Gives {metrics, checks: [{group, title, weight, why, found}]};
// `found` are the elements (or addresses) it is about: none is well.
(async () => {
  const all = (selector, root = document) => [...root.querySelectorAll(selector)];
  const checks = [];
  const check = (group, title, weight, why, found) => checks.push({ group, title, weight, why, found });
  const path = (element) => {
    const parts = [];
    for (let e = element; e && e.nodeType === 1; e = e.parentElement) {
      if (e.id && document.querySelectorAll('#' + CSS.escape(e.id)).length === 1) {
        parts.unshift('#' + CSS.escape(e.id));
        break;
      }
      const same = e.parentElement ? [...e.parentElement.children].filter((c) => c.localName === e.localName) : [];
      parts.unshift(CSS.escape(e.localName) + (same.length > 1 ? `:nth-of-type(${same.indexOf(e) + 1})` : ''));
    }
    return parts.join(' > ');
  };
  const most = 50;
  const elements = (list) => [...list].slice(0, most).map((e) => ({ element: path(e) }));
  const texts = (list) => [...list].slice(0, most).map((text) => ({ text }));
  const hidden = (e) => !e.checkVisibility({ visibilityProperty: true }) || !!e.closest('[aria-hidden=true], [inert]');
  const seen = (selector) => all(selector).filter((e) => !hidden(e));
  const words = (e) => (e.innerText ?? e.textContent ?? '').trim();
  const by = (e) => (e.getAttribute('aria-labelledby') ?? '').split(/\s+/).map((id) => id && document.getElementById(id));
  const named = (e) =>
    !!(
      e.getAttribute('aria-label')?.trim() ||
      by(e).some((l) => l && (words(l) || l.textContent.trim())) ||
      words(e) ||
      e.getAttribute('title')?.trim() ||
      all('img[alt], [aria-label], svg title', e).some((i) => (i.alt ?? i.getAttribute('aria-label') ?? i.textContent)?.trim())
    );

  // ---- accessibility ----
  const A = 'Accessibility';
  check(A, 'Images have a text', 10, 'A screen reader says it in place of the image (alt; empty for decoration).',
    elements(seen('img:not([alt]), input[type=image]:not([alt]), area[href]:not([alt])').filter((e) => !/^(presentation|none)$/.test(e.getAttribute('role')) && !e.getAttribute('aria-label') && !e.title)));
  check(A, 'Buttons have a name', 10, 'Without one a screen reader only says “button”.',
    elements(seen('button, [role=button], input[type=button]').filter((e) => !named(e) && !e.value)));
  check(A, 'Links have a name', 7, 'Without one a screen reader only says “link”.', elements(seen('a[href]').filter((e) => !named(e))));
  check(A, 'Fields have a label', 7, 'A placeholder is none: it goes when something is typed.',
    elements(seen('input:not([type=hidden], [type=button], [type=submit], [type=reset], [type=image]), select, textarea').filter((e) => !e.labels?.length && !e.getAttribute('aria-label') && !by(e).some(Boolean) && !e.title)));
  check(A, 'The page says its language', 7, 'Screen readers choose their voice by <html lang>.',
    /^[a-z]{2,3}(-[a-z0-9]+)*$/i.test(document.documentElement.lang) ? [] : [{ element: 'html' }]);
  check(A, 'The page has a title', 7, 'It is what tells its tab from the others.', document.title.trim() ? [] : [{ element: 'head' }]);
  const viewport = document.querySelector('meta[name=viewport]')?.content ?? '';
  check(A, 'The page can be zoomed', 10, 'People who see less need it: no user-scalable=no, no maximum-scale below 5.',
    /user-scalable\s*=\s*(no|0)/.test(viewport) || parseFloat(viewport.match(/maximum-scale\s*=\s*([\d.]+)/)?.[1] ?? 5) < 5 ? [{ element: 'meta[name=viewport]' }] : []);
  let level = 0;
  check(A, 'Headings go down one level at a time', 3, 'People find their way in a page by its headings.',
    elements(seen('h1, h2, h3, h4, h5, h6').filter((e) => {
      const n = +e.localName[1], skipped = level && n > level + 1;
      level = n;
      return skipped;
    })));
  check(A, 'Frames have a title', 7, 'It says what is in them.', elements(seen('iframe, frame').filter((e) => !e.title && !e.getAttribute('aria-label'))));
  check(A, 'Tab goes through the page in its order', 7, 'A tabindex above 0 makes it jump.', elements(seen('[tabindex]').filter((e) => e.tabIndex > 0)));
  const roles = 'alert alertdialog application article banner blockquote button caption cell checkbox code columnheader combobox complementary contentinfo definition deletion dialog directory document emphasis feed figure form generic grid gridcell group heading img image insertion link list listbox listitem log main mark marquee math menu menubar menuitem menuitemcheckbox menuitemradio meter navigation none note option paragraph presentation progressbar radio radiogroup region row rowgroup rowheader scrollbar search searchbox separator slider spinbutton status strong subscript suggestion superscript switch tab table tablist tabpanel term textbox time timer toolbar tooltip tree treegrid treeitem'.split(' ');
  check(A, 'Roles are known ones', 7, 'Others mean nothing to a screen reader.',
    elements(all('[role]').filter((e) => !e.getAttribute('role').trim().split(/\s+/).some((r) => roles.includes(r) || r.startsWith('doc-') || r.startsWith('graphics-')))));
  check(A, 'ARIA refers to what is there', 7, 'An id that is nowhere says nothing.',
    elements(all('[aria-labelledby], [aria-describedby]').filter((e) => ['aria-labelledby', 'aria-describedby'].some((a) => (e.getAttribute(a) ?? '').split(/\s+/).some((id) => id && !document.getElementById(id))))));
  check(A, 'Nothing hidden can have the focus', 7, 'The keyboard would be nowhere.',
    elements(all('[aria-hidden=true]').filter((e) => [e, ...all('a[href], button, input, select, textarea, [tabindex]', e)].some((f) => f.tabIndex >= 0 && !f.disabled && f.checkVisibility({ visibilityProperty: true }) && !f.closest('[inert]') && (f !== e || f.matches('a[href], button, input, select, textarea, [tabindex]'))))));
  check(A, 'Lists hold list items', 7, 'A screen reader says how many there are.',
    elements(seen('ul, ol').filter((e) => [...e.children].some((c) => !/^(li|script|template|style)$/.test(c.localName)) && !e.getAttribute('role'))));

  const canvas = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  const known = new Map();
  const colour = (text) => {
    if (!known.has(text)) {
      canvas.clearRect(0, 0, 1, 1);
      canvas.fillStyle = text;
      canvas.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = canvas.getImageData(0, 0, 1, 1).data;
      known.set(text, [r, g, b, a / 255]);
    }
    return known.get(text);
  };
  const over = (top, below) => {
    const a = top[3] + below[3] * (1 - top[3]);
    return a ? [0, 1, 2].map((i) => (top[i] * top[3] + below[i] * below[3] * (1 - top[3])) / a).concat(a) : [0, 0, 0, 0];
  };
  const light = (c) => {
    const [r, g, b] = c.slice(0, 3).map((v) => ((v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const faint = [];
  const walk = document.createTreeWalker(document.body ?? document.documentElement, NodeFilter.SHOW_TEXT);
  const done = new Set();
  for (let n = 0; n < 5000 && walk.nextNode(); n++) {
    const e = walk.currentNode.parentElement;
    if (!walk.currentNode.data.trim() || !e || done.has(e) || /^(script|style|noscript|option|title)$/.test(e.localName)) continue;
    done.add(e);
    if (hidden(e) || e.closest(':disabled')) continue;
    let behind = [0, 0, 0, 0], sure = true;
    for (let p = e; p && behind[3] < 1; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (s.backgroundImage !== 'none' || s.opacity !== '1' || s.mixBlendMode !== 'normal') sure = false;
      behind = over(behind, colour(s.backgroundColor));
    }
    const style = getComputedStyle(e);
    // (what cannot be told is not said)
    if (!sure || style.textShadow !== 'none' || style.webkitTextFillColor !== style.color) continue;
    behind = over(behind, matchMedia('(prefers-color-scheme: dark)').matches && /dark/.test(getComputedStyle(document.documentElement).colorScheme) ? [18, 18, 18, 1] : [255, 255, 255, 1]);
    const [a, b] = [light(over(colour(style.color), behind)), light(behind)].sort((x, y) => y - x);
    const size = parseFloat(style.fontSize), ratio = (a + 0.05) / (b + 0.05);
    if (ratio < (size >= 24 || (size >= 18.66 && style.fontWeight >= 700) ? 3 : 4.5) - 0.01) {
      faint.push({ element: path(e), text: `${ratio.toFixed(2)} : 1` });
    }
  }
  check(A, 'Texts stand out from what is behind them', 7, 'At least 4.5 : 1, for large ones 3 : 1.', faint.slice(0, most));

  // ---- good practice ----
  const G = 'Good Practice';
  const loaded = performance.getEntriesByType('resource');
  const page = performance.getEntriesByType('navigation')[0] ?? {};
  check(G, 'The connection is secure', 5, 'With HTTP others can read and change the page on its way.',
    isSecureContext && location.protocol !== 'http:' || /^(localhost|127\.|\[::1\])/.test(location.hostname) || location.protocol === 'file:' ? [] : texts([location.origin]));
  check(G, 'All of it comes over a secure connection', 5, 'One script over HTTP is enough to change the page.',
    location.protocol === 'https:' ? texts(loaded.map((r) => r.name).filter((u) => u.startsWith('http:'))) : []);
  check(G, 'The page has a doctype', 1, 'Without <!doctype html> browsers lay it out as those of the nineties did.', document.compatMode === 'CSS1Compat' ? [] : [{ element: 'html' }]);
  check(G, 'Images have their own shape', 1, 'These are drawn wider or higher than they are.',
    elements(seen('img').filter((e) => e.naturalWidth > 1 && e.clientWidth > 4 && e.clientHeight > 4 && getComputedStyle(e).objectFit === 'fill' && Math.abs(e.naturalWidth / e.naturalHeight / (e.clientWidth / e.clientHeight) - 1) > 0.05 && !/svg/.test(e.currentSrc))));
  check(G, 'Images are sharp', 1, 'These have fewer pixels than the screen they are drawn on.',
    elements(seen('img').filter((e) => e.naturalWidth > 1 && e.clientWidth > 64 && !/svg/.test(e.currentSrc) && e.naturalWidth < e.clientWidth * Math.min(devicePixelRatio, 2) * 0.75)));
  check(G, 'No id is there twice', 1, 'Labels, links and scripts find only the first.',
    texts(Object.entries(Object.groupBy(all('[id]').filter((e) => e.id), (e) => e.id)).filter(([, l]) => l.length > 1).map(([id]) => '#' + id)));
  check(G, 'Links to other sites in a new tab give nothing away', 1, 'rel=opener lets the other site send this page elsewhere.',
    elements(all('a[target=_blank][rel~=opener]').filter((e) => e.origin !== location.origin)));

  // ---- being found ----
  const F = 'Search Engines';
  check(F, 'The page has a title', 1, 'It is the headline of a result.', document.title.trim() ? [] : [{ element: 'head' }]);
  check(F, 'The page has a description', 1, 'Results show it below the title (<meta name=description>).',
    document.querySelector('meta[name=description]')?.content.trim() ? [] : [{ element: 'head' }]);
  check(F, 'The page may be found', 4, 'It asks search engines to leave it out (noindex).',
    elements(all('meta[name=robots], meta[name=googlebot]').filter((e) => /noindex|none/i.test(e.content))));
  check(F, 'The server says the page is there', 1, 'A result that is an error is not kept.', (page.responseStatus ?? 200) < 400 ? [] : texts([`The server answered ${page.responseStatus}`]));
  check(F, 'The page fits a phone', 1, 'It needs <meta name=viewport content="width=device-width">.', /width\s*=/.test(viewport) || /initial-scale/.test(viewport) ? [] : [{ element: 'head' }]);
  check(F, 'Links say where they go', 1, '“Click here” tells nobody.',
    elements(seen('a[href]').filter((e) => /^(click here|here|this|more|read more|learn more|link|start|go)$/i.test(words(e)) && !e.getAttribute('aria-label'))));
  check(F, 'Links have an address', 1, 'One that only a script follows is not followed by search engines.',
    elements(all('a').filter((e) => (!e.hasAttribute('href') && e.hasAttribute('onclick')) || /^javascript:(?!void)/.test(e.getAttribute('href') ?? ''))));
  check(F, 'The page has one address', 1, 'More than one <link rel=canonical>, or one that is no address.',
    elements(all('link[rel=canonical]').length > 1 ? all('link[rel=canonical]') : all('link[rel=canonical]').filter((e) => !URL.canParse(e.getAttribute('href') ?? ''))));

  // ---- speed: what would help ----
  const S = 'Speed';
  const kb = (n) => `${Math.round(n / 1000)} kB`;
  const file = (r, n) => ({ text: `${kb(n)}  ${r.name}` });
  check(S, 'Nothing holds the page up', 0, 'These load before anything is drawn: defer scripts, split styles.', texts(loaded.filter((r) => r.renderBlockingStatus === 'blocking').map((r) => r.name)));
  check(S, 'Texts are sent compressed', 0, 'gzip, Brotli or zstd make them a quarter as large.',
    loaded.filter((r) => /script|css|link|fetch|xmlhttprequest/.test(r.initiatorType) && r.decodedBodySize > 1400 && r.encodedBodySize === r.decodedBodySize && /\.(js|css|json|svg|html?|txt|xml)(\?|$)|^[^.]*$/.test(new URL(r.name).pathname.split('/').pop())).slice(0, most).map((r) => file(r, r.encodedBodySize)));
  const sizes = new Map(loaded.map((r) => [r.name, r]));
  check(S, 'Images are no larger than they are drawn', 0, 'srcset gives each screen its own.',
    seen('img').filter((e) => e.clientWidth && e.naturalWidth * e.naturalHeight > 4 * e.clientWidth * e.clientHeight * devicePixelRatio ** 2 && (sizes.get(e.currentSrc)?.encodedBodySize ?? 0) > 20000).slice(0, most).map((e) => ({ element: path(e), text: `${kb(sizes.get(e.currentSrc).encodedBodySize)}, ${e.naturalWidth} × ${e.naturalHeight} for ${e.clientWidth} × ${e.clientHeight}` })));
  check(S, 'Images far below wait until they are near', 0, 'loading=lazy leaves the network to what is seen.',
    elements(all('img:not([loading=lazy])').filter((e) => e.checkVisibility() && e.getBoundingClientRect().top + scrollY > innerHeight * 3 && !e.currentSrc.startsWith('data:'))));
  check(S, 'Images keep their place while they load', 0, 'Without width and height the page jumps.',
    elements(seen('img:not([width][height])').filter((e) => { const s = e.attributeStyleMap; return !(s.has('height') || s.has('aspect-ratio')) && getComputedStyle(e).aspectRatio === 'auto' && getComputedStyle(e).position === 'static'; })));
  const count = all('*').length;
  check(S, 'The page is not too large', 0, 'More than 1400 elements make each change slow.', count > 1400 ? texts([`${count} elements`]) : []);
  const bytes = loaded.reduce((n, r) => n + r.transferSize, page.transferSize ?? 0);
  check(S, 'Little is loaded', 0, 'More than 2.5 MB takes long on a phone. The largest:',
    bytes > 2.5e6 ? loaded.toSorted((a, b) => b.transferSize - a.transferSize).slice(0, 8).map((r) => file(r, r.transferSize)) : []);

  const metrics = { shift: 0, blocked: 0 };
  metrics.paint = performance.getEntriesByName('first-contentful-paint')[0]?.startTime;
  const watch = (type, f) => {
    try {
      new PerformanceObserver((l) => l.getEntries().forEach(f)).observe({ type, buffered: true });
    } catch {}
  };
  watch('largest-contentful-paint', (e) => (metrics.largest = e.startTime));
  watch('layout-shift', (e) => e.hadRecentInput || (metrics.shift += e.value));
  watch('longtask', (e) => (metrics.blocked += Math.max(0, e.duration - 50)));
  await new Promise((done) => setTimeout(done, 200));
  return { metrics, checks };
})()
