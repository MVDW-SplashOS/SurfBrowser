// A page being translated. Text is taken paragraph by paragraph, those on
// the screen first; links, bold text and the like go along as numbered tags
// and come back around the words they belong to. The page keeps its own
// elements (and what its scripts attached to them): only text changes.
(function (tell) {
  if (window.surfTranslation) return window.surfTranslation.start();
  const SKIP = 'script,style,noscript,template,code,pre,kbd,samp,textarea,input,select,svg,math,canvas,iframe,object,'
    + 'video,audio,[contenteditable=""],[contenteditable="true"],[translate="no"],.notranslate,.material-icons';
  const isText = n => n.nodeType === Node.TEXT_NODE, isElement = n => n.nodeType === Node.ELEMENT_NODE;
  const skipped = e => e.matches(SKIP);
  const letters = /\p{L}/u;
  // text that is a translation already
  const done = new WeakMap();
  // what was changed: a node's children and texts as they were
  let before = new Map(), texts = new Map();
  let queue = [], waiting = new Map(), next = 1, on = false, title = null;

  const inline = e => {
    const d = getComputedStyle(e).display;
    return d.startsWith('inline') || d === 'contents' || d.startsWith('ruby');
  };
  const flows = e => skipped(e) || (inline(e) && [...e.children].every(flows));
  const fresh = n => isText(n) ? letters.test(n.data) && done.get(n) !== n.data
    : isElement(n) && !skipped(n) && [...n.childNodes].some(fresh);

  // runs of text and inline elements in `el` and below it
  const collect = (el, found) => {
    if (isElement(el) && skipped(el)) return;
    if (el.shadowRoot) collect(el.shadowRoot, found);
    let run = [];
    const flush = () => {
      const nodes = run;
      run = [];
      if (!nodes.some(fresh)) return;
      // a row of links or buttons is no sentence: one by one
      const items = nodes.filter(isElement).filter(e => letters.test(e.textContent));
      const row = items.length > 1 && !nodes.some(n => isText(n) && letters.test(n.data))
        && items.some(e => e.nodeName === 'LI' || getComputedStyle(e).display !== 'inline' || (e.nextSibling && isElement(e.nextSibling)));
      if (row) for (const e of items) collect(e, found);
      else found.push({ parent: el, nodes });
    };
    for (const n of el.childNodes) {
      if (isText(n)) run.push(n);
      else if (isElement(n)) {
        if (flows(n)) run.push(n); else { flush(); if (getComputedStyle(n).display !== 'none') collect(n, found); }
      }
    }
    flush();
  };

  const escape = t => t.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  const write = unit => {
    unit.elements = [];
    const one = n => {
      if (isText(n)) return escape(n.data.replace(/\s+/g, ' '));
      if (!isElement(n)) return '';
      const i = unit.elements.push(n) - 1;
      // (an image, an icon, code: stays as it is)
      if (skipped(n) || !letters.test(n.textContent)) return `<img i="${i}">`;
      return `<span i="${i}">${[...n.childNodes].map(one).join('')}</span>`;
    };
    return unit.nodes.map(one).join('');
  };

  const unescape = t => t.replace(/&(amp|lt|gt|quot|apos|nbsp|#\d+|#x[\da-f]+);/gi, (all, e) => {
    const named = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: '\u00a0' }[e.toLowerCase()];
    return named || String.fromCodePoint(/^#x/i.test(e) ? parseInt(e.slice(2), 16) : +e.slice(1));
  });
  // (no HTML parser: pages may forbid it, and only these two tags are ours)
  const read = html => {
    const root = { children: [] }, stack = [root];
    for (const [, tag, text] of html.matchAll(/<([^>]*)>|([^<]+)/g)) {
      const top = stack[stack.length - 1];
      if (text !== undefined) { top.children.push(unescape(text)); continue; }
      if (tag[0] === '/') { if (stack.length > 1 && tag.startsWith('/span')) stack.pop(); continue; }
      const i = /\bi="(\d+)"/.exec(tag);
      if (!i) continue;
      const node = { i: +i[1], children: [] };
      top.children.push(node);
      if (tag.startsWith('span')) stack.push(node);
    }
    return root;
  };

  const put = (unit, tree) => {
    const used = new Set();
    // `parent`'s nodes `old` become the translated ones
    const build = (parent, old, children) => {
      // spaces next to what stayed as it is (an icon, code) get lost
      children.forEach((c, i) => {
        const e = typeof c === 'string' ? null : unit.elements[c.i];
        if (!e || c.children.length) return;
        const [l, r] = [e.previousSibling, e.nextSibling], [a, b] = [children[i - 1], children[i + 1]];
        if (typeof a === 'string' && l && isText(l) && /\s$/.test(l.data) && /[\p{L}\p{N}]$/u.test(a)) children[i - 1] = a + ' ';
        if (typeof b === 'string' && r && isText(r) && /^\s/.test(r.data) && /^[\p{L}\p{N}]/u.test(b)) children[i + 1] = ' ' + b;
      });
      if (!before.has(parent)) before.set(parent, [...parent.childNodes]);
      // its own text nodes are used again: page scripts hold on to them
      const own = old.filter(isText);
      const now = [];
      for (const c of children) {
        if (typeof c === 'string') {
          let t = own.shift();
          if (!t) t = document.createTextNode('');
          else if (!texts.has(t)) texts.set(t, t.data);
          t.data = c;
          done.set(t, c);
          now.push(t);
        } else {
          const e = unit.elements[c.i];
          // (a tag split over two places: the second time only its text)
          if (!e) continue;
          if (used.has(e)) { now.push(...c.children.filter(x => typeof x === 'string').map(x => {
            const t = document.createTextNode(x); done.set(t, x); return t; })); continue; }
          used.add(e);
          if (c.children.length) build(e, [...e.childNodes], c.children);
          now.push(e);
        }
      }
      for (const t of own) {
        if (!texts.has(t)) texts.set(t, t.data);
        t.data = '';
        now.push(t);
      }
      // comments, and elements the translation lost
      for (const n of old) if (!now.includes(n) && !used.has(n)) now.push(n);
      const end = old.length ? old[old.length - 1].nextSibling : null;
      const same = old.length === now.length && old.every((n, i) => n === now[i]);
      if (!same) for (const n of now) parent.insertBefore(n, end && end.parentNode === parent ? end : null);
    };
    const [first] = unit.nodes, last = unit.nodes[unit.nodes.length - 1];
    if (!unit.nodes.every(n => n.parentNode === unit.parent)) return;
    // the spaces around it belong to the page
    const space = (n, re) => isText(n) ? re.exec(n.data)[0] : '';
    const start = space(first, /^\s*/), end = space(last, /\s*$/);
    const kids = tree.children;
    if (start && typeof kids[0] === 'string') kids[0] = start + kids[0].trimStart();
    if (end && typeof kids[kids.length - 1] === 'string') kids[kids.length - 1] = kids[kids.length - 1].trimEnd() + end;
    build(unit.parent, unit.nodes, kids);
  };

  // ---- what to translate next: near the screen first
  const near = unit => {
    const last = unit.nodes[unit.nodes.length - 1];
    if (!unit.nodes[0].isConnected || !last.isConnected) return Infinity;
    // (of the text: its parent may have no box of its own)
    const range = document.createRange(), h = innerHeight;
    range.setStartBefore(unit.nodes[0]);
    range.setEndAfter(last);
    const r = range.getBoundingClientRect();
    if (!r.width && !r.height) return 1e6;
    return r.bottom < 0 ? -r.bottom + h : r.top > h ? r.top - h : 0;
  };
  const pump = () => {
    if (!on || waiting.size >= 2 || !queue.length) return;
    const far = queue.map(u => [near(u), u]).filter(([d]) => d !== Infinity);
    const close = far.filter(([d]) => d <= innerHeight * 3).sort((a, b) => a[0] - b[0]);
    let size = 0;
    const take = [];
    for (const [, u] of close) {
      if (take.length && size > 1500) break;
      if (!u.nodes.some(fresh)) { queue.splice(queue.indexOf(u), 1); continue; }
      u.html = write(u);
      size += u.html.length;
      take.push(u);
    }
    if (!take.length) return;
    queue = queue.filter(u => !take.includes(u));
    const id = next++;
    waiting.set(id, take);
    tell({ kind: 'texts', id, texts: take.map(u => u.html) });
    pump();
  };

  const add = root => {
    const found = [];
    collect(root, found);
    const have = new Set(queue.flatMap(u => u.nodes));
    queue.push(...found.filter(u => !u.nodes.some(n => have.has(n))));
    pump();
  };
  const translateTitle = () => {
    if (!title && letters.test(document.title)) {
      title = { old: document.title };
      waiting.set('title', [title]);
      tell({ kind: 'texts', id: 'title', texts: [escape(document.title)] });
    }
  };

  let later = 0;
  const changed = new Set();
  const observer = new MutationObserver(list => {
    for (const m of list) {
      const e = isText(m.target) ? m.target.parentNode : m.target;
      if (e) changed.add(e);
    }
    if (later || !changed.size) return;
    later = setTimeout(() => {
      later = 0;
      const all = [...changed];
      changed.clear();
      if (!on) return;
      for (let e of all.filter(e => e.isConnected && !all.some(o => o !== e && o.contains(e)))) {
        // from the paragraph it is in
        while (isElement(e) && e.parentElement && e !== document.body && flows(e)) e = e.parentElement;
        add(e);
      }
    }, 200);
  });
  const watch = () => observer.observe(document.body, { childList: true, characterData: true, subtree: true });
  let scrolled = 0;
  addEventListener('scroll', () => {
    if (on && !scrolled) scrolled = setTimeout(() => { scrolled = 0; pump(); }, 100);
  }, { capture: true, passive: true });

  document.addEventListener('surf-translated', e => {
    const { id, texts: translated } = e.detail, units = waiting.get(id);
    waiting.delete(id);
    if (!units || !on) return;
    if (id === 'title') {
      title.now = document.title = unescape(translated[0]);
      return;
    }
    units.forEach((u, i) => {
      // (one paragraph the page is changing does not stop the others)
      try { put(u, read(translated[i])); } catch (e) { console.error('Surf: not translated:', e.stack, u.html, translated[i]); }
    });
    // our own changes are no news
    for (const m of observer.takeRecords()) {
      const t = m.target;
      if (isText(t) ? done.get(t) !== t.data : [...m.addedNodes].some(fresh)) changed.add(isText(t) ? t.parentNode : t);
    }
    pump();
  });

  window.surfTranslation = {
    start() {
      if (on) return;
      on = true;
      queue = [];
      waiting.clear();
      add(document.body);
      translateTitle();
      watch();
    },
    stop() {
      on = false;
      observer.disconnect();
      queue = [];
      waiting.clear();
      for (const [t, data] of texts) { t.data = data; done.delete(t); }
      for (const [parent, nodes] of before) {
        // (only where the page did not change it since)
        if (nodes.every(n => parent.contains(n))) parent.replaceChildren(...nodes);
      }
      if (title && document.title === title.now) document.title = title.old;
      title = null;
      before = new Map();
      texts = new Map();
    },
  };
  window.surfTranslation.start();
})
