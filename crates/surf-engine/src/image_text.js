// Text in images can be selected as the page's own: drag over it, or click
// twice (a word) or three times (the line). `ask(json, answer)` has an image
// read and says which request that is; `ask('{"first": request}')` puts that one
// before all others (`gone`: nobody waits for it now). The first answers can
// be only where there is text (`places`: 1, or 2 when that is all of it): the
// user can begin to select then, and the letters come while they drag. `report(json)` tells
// what is selected, and which translation the pointer is over. The function it
// returns puts a translation in the place of what was selected.
//
// The page must not get at the text of an image of another site before the
// user selects it, so what handles text uses the browser's own functions, as
// they were before the page's scripts ran, and the page's DOM has no text
// until then (in a closed shadow root). The pointer stays the page's: only
// what begins over text is taken from it, and once that is a drag.
(function (report, ask) {
  'use strict';
  const { bind, call } = Function.prototype;
  const own = f => bind.call(call, f);
  const get = (type, name) => own(Object.getOwnPropertyDescriptor(type.prototype, name).get);
  const doc = document, parse = JSON.parse, string = JSON.stringify, none = Object.create;
  const rect = own(Element.prototype.getBoundingClientRect), style = own(getComputedStyle);
  const make = own(Document.prototype.createElement), makeNS = own(Document.prototype.createElementNS);
  const makeText = own(Document.prototype.createTextNode), append = own(Node.prototype.appendChild);
  const attach = own(Element.prototype.attachShadow), attr = own(Element.prototype.setAttribute);
  const remove = own(Element.prototype.remove), css = get(HTMLElement, 'style');
  const setCss = own(Object.getOwnPropertyDescriptor(CSSStyleDeclaration.prototype, 'cssText').set);
  const setStyle = own(CSSStyleDeclaration.prototype.setProperty);
  const getStyle = own(CSSStyleDeclaration.prototype.getPropertyValue);
  const priority = own(CSSStyleDeclaration.prototype.getPropertyPriority);
  const cut = own(String.prototype.slice), said = own(Selection.prototype.toString);
  const extent = own(Selection.prototype.setBaseAndExtent), forget = own(Selection.prototype.removeAllRanges);
  const within = own(ShadowRoot.prototype.getSelection);
  const anchor = get(Selection, 'anchorNode'), anchorAt = get(Selection, 'anchorOffset');
  const focus = get(Selection, 'focusNode'), focusAt = get(Selection, 'focusOffset');
  const rangeFrom = own(Range.prototype.setStart), rangeTo = own(Range.prototype.setEnd);
  const rangeRect = own(Range.prototype.getBoundingClientRect);
  const selection = own(getSelection), setData = own(DataTransfer.prototype.setData);
  const path = own(Event.prototype.composedPath), stop = own(Event.prototype.stopImmediatePropagation);
  const point = own(Document.prototype.elementsFromPoint), full = get(Element, 'scrollWidth');
  const later = setTimeout.bind(window), every = setInterval.bind(window);
  const { hypot, min, max, abs } = Math;

  // ---- what the images say: by address
  const known = none(null);
  let count = 0;
  const source = img => img.currentSrc || img.src;

  // As splash-ocr-client's Text::json, with all of it as one string: line i
  // begins at `from[i]`, its character k at `from[i] + at[i][k]`.
  const text = v => {
    let all = '';
    const from = [], at = [];
    for (let i = 0; i < v.lines.length; i++) {
      const l = v.lines[i], begin = all.length, places = [0];
      for (let k = 0; k < l.text.length; k++) {
        all += l.text[k];
        places[k + 1] = all.length - begin;
      }
      from[i] = begin;
      at[i] = places;
      all += l.after;
    }
    return { all, from, at, lines: v.lines, w: v.width, h: v.height };
  };

  // (`ahead`: nobody pointed at it yet)
  const want = (img, ahead) => {
    const src = source(img);
    const now = known[src];
    // (one that waits for others: the pointer is on it again)
    if (now && !now.done) ask(string({ first: now.id }));
    if (now) return now;
    if (++count > 300) {
      // the one that was read longest ago
      for (const old in known) if (known[old].done) { delete known[old]; count--; break; }
    }
    const k = known[src] = { text: null, done: false, all: false, id: 0 };
    k.id = ask(string({ src, ahead: !!ahead }), json => {
      const v = json ? parse(json) : null;
      if (!v) {
        // too many others went first; again when the pointer is still here
        if (known[src] === k) { delete known[src]; count--; }
        if (hovered === img) later(() => rest(img), 400);
        if (press && press.k === k) press = null;
        if (late && late.k === k) late = null;
        if (shown && shown.t.guess && shown.t === k.text) close();
        if (ahead) next();
        return;
      }
      k.done = !v.places;
      k.all = v.places !== 1;
      k.text = v.lines && v.lines.length ? text(v) : null;
      if (k.text) k.text.guess = !k.done;
      arrived(k);
      if (ahead && k.done) next();
    });
    return k;
  };

  // The pointer is on it for a moment: it is read first, and the ones before
  // it go on after that. What was dragged over just now goes before it.
  const rest = img => {
    if (hovered !== img) return;
    if (press || late) later(() => rest(img), 200);
    else want(img);
  };

  // Who points at one image often goes on to the next: those in view are read
  // before that, the nearest first, when nothing else is to be read.
  const tried = none(null);
  let queue = [], reading = 0, scan = 0;
  const next = () => { reading = max(0, reading - 1); ahead(); };
  const ahead = () => {
    // (two: one is fetched while the other is read)
    while (reading < 2 && queue.length) {
      const img = queue.shift(), src = source(img);
      if (known[src] || tried[src] || !img.isConnected || !readable(img)) continue;
      tried[src] = true;
      reading++;
      want(img, true);
    }
  };
  const survey = () => {
    clearTimeout(scan);
    scan = later(() => {
      if (!last) return;
      const found = [], all = doc.images;
      for (let i = 0; i < all.length && i < 2000; i++) {
        const img = all[i], src = source(img);
        if (known[src] || tried[src] || !readable(img) || img.naturalWidth * img.naturalHeight > 6e6) continue;
        const r = rect(img);
        if (r.width < 100 || r.height < 50 || r.bottom < 0 || r.right < 0 || r.top > innerHeight || r.left > innerWidth) continue;
        found.push([hypot(max(r.left - last.x, last.x - r.right, 0), max(r.top - last.y, last.y - r.bottom, 0)), img]);
      }
      found.sort((a, b) => a[0] - b[0]);
      queue = found.slice(0, 60).map(f => f[1]);
      ahead();
    }, 150);
  };

  // ---- places
  // Where the image itself is in the view (object-fit, borders), and what of
  // it shows; null for one that is turned.
  const place = img => {
    const r = rect(img), cs = style(window, img);
    const kx = r.width / img.offsetWidth, ky = r.height / img.offsetHeight;
    if (!(kx > 0 && abs(kx / ky - 1) < 0.05)) return null;
    if (cs.transform !== 'none') {
      const m = new DOMMatrixReadOnly(cs.transform);
      if (abs(m.b) + abs(m.c) > 0.001 || m.a < 0 || m.d < 0) return null;
    }
    const n = name => parseFloat(cs[name]) || 0;
    const left = r.left + (n('borderLeftWidth') + n('paddingLeft')) * kx;
    const top = r.top + (n('borderTopWidth') + n('paddingTop')) * ky;
    const bw = r.right - (n('borderRightWidth') + n('paddingRight')) * kx - left;
    const bh = r.bottom - (n('borderBottomWidth') + n('paddingBottom')) * ky - top;
    const iw = img.naturalWidth * kx, ih = img.naturalHeight * ky;
    let w = bw, h = bh;
    if (cs.objectFit !== 'fill') {
      const fits = min(bw / iw, bh / ih);
      const s = { contain: fits, cover: max(bw / iw, bh / ih), none: 1, 'scale-down': min(1, fits) }[cs.objectFit] || 1;
      w = iw * s;
      h = ih * s;
    }
    const at = cs.objectPosition.split(' ');
    const off = (v, room, k) => (/^-?[\d.]+%$/.test(v) ? room * parseFloat(v) / 100 : /^-?[\d.]+px$/.test(v) ? parseFloat(v) * k : room / 2);
    const x = left + off(at[0], bw - w, kx), y = top + off(at[1], bh - h, ky);
    // cut off by itself, and by what scrolls it
    const clip = [left, top, left + bw, top + bh];
    for (let e = img; (e = e.assignedSlot || e.parentElement || (e.getRootNode() || {}).host);) {
      if (e === doc.body || e === doc.documentElement) break;
      const o = style(window, e);
      if (o.overflowX === 'visible' && o.overflowY === 'visible') continue;
      const b = rect(e);
      if (o.overflowX !== 'visible') { clip[0] = max(clip[0], b.left); clip[2] = min(clip[2], b.right); }
      if (o.overflowY !== 'visible') { clip[1] = max(clip[1], b.top); clip[3] = min(clip[3], b.bottom); }
    }
    return { x, y, w, h, clip };
  };

  // A point of the view, in the image's own pixels.
  const inside = (t, p, x, y) => [(x - p.x) / p.w * t.w, (y - p.y) / p.h * t.h];
  const along = (q, p) => {
    const ux = q[1][0] - q[0][0], uy = q[1][1] - q[0][1], vx = q[3][0] - q[0][0], vy = q[3][1] - q[0][1];
    const rx = p[0] - q[0][0], ry = p[1] - q[0][1], area = ux * vy - uy * vx || 1e-9;
    return [(rx * vy - ry * vx) / area, (ux * ry - uy * rx) / area];
  };
  const on = (q, u, v) => [
    q[0][0] + (q[1][0] - q[0][0]) * u + (q[3][0] - q[0][0]) * v,
    q[0][1] + (q[1][1] - q[0][1]) * u + (q[3][1] - q[0][1]) * v,
  ];
  const hold = x => min(1, max(0, x));
  // The nearest line, and how far it is, in heights of it.
  const nearest = (t, p) => {
    let best = null;
    for (let i = 0; i < t.lines.length; i++) {
      const q = t.lines[i].quad, [u, v] = along(q, p), c = on(q, hold(u), hold(v));
      const away = hypot(c[0] - p[0], c[1] - p[1]);
      if (!best || away < best.away) best = { i, u, away, high: hypot(q[3][0] - q[0][0], q[3][1] - q[0][1]) };
    }
    return best;
  };
  const character = (l, u) => {
    let best = 0, off = Infinity;
    for (let k = 0; k < l.cells.length; k++) {
      const d = max(l.cells[k][0] - u, u - l.cells[k][1], 0);
      if (d < off) { off = d; best = k; }
    }
    return best;
  };
  // The place between two characters nearest to a point: [line, character].
  const near = (t, p) => {
    const { i, u } = nearest(t, p), l = t.lines[i], k = character(l, u), c = l.cells[k];
    // (written from the right: what follows is to the left)
    const beside = j => l.cells[j][0] < c[0];
    const left = k + 1 < l.cells.length ? beside(k + 1) : k > 0 && !beside(k - 1);
    return [i, k + (u > (c[0] + c[1]) / 2 !== left ? 1 : 0)];
  };
  const before = (a, b) => a[0] < b[0] || (a[0] === b[0] && a[1] <= b[1]);
  const over = (t, p) => {
    const n = nearest(t, p);
    return n && n.away <= n.high * 0.25 ? n : null;
  };
  const word = (t, p) => {
    const { i, u } = nearest(t, p), kinds = t.lines[i].kinds;
    let a = character(t.lines[i], u), b = a + 1;
    const kind = kinds[a];
    while (kind < 2 && a > 0 && kinds[a - 1] === kind) a--;
    while (kind < 2 && b < kinds.length && kinds[b] === kind) b++;
    return [[i, a], [i, b]];
  };
  // What is selected, line by line: [line, from, to].
  const parts = (t, a, b) => {
    if (!before(a, b)) [a, b] = [b, a];
    const out = [];
    for (let i = a[0]; i <= b[0]; i++) {
      const from = i === a[0] ? a[1] : 0, to = i === b[0] ? b[1] : t.lines[i].text.length;
      if (from < to) out[out.length] = [i, from, to];
    }
    return out;
  };
  const marks = (t, a, b) => {
    const out = [];
    for (const [i, from, to] of parts(t, a, b)) {
      const l = t.lines[i], cells = l.cells.slice(from, to).sort((x, y) => x[0] - y[0]);
      const runs = [];
      for (const c of cells) {
        const last = runs[runs.length - 1];
        if (last && c[0] <= last[1] + 1e-6) last[1] = max(last[1], c[1]);
        else runs.push([c[0], c[1]]);
      }
      for (const [x, y] of runs) out.push([on(l.quad, x, 0), on(l.quad, y, 0), on(l.quad, y, 1), on(l.quad, x, 1)]);
    }
    return out;
  };

  // ---- the image under the pointer
  // (sites put things on top of their images: seen through, it still counts)
  const covers = e => {
    if (/^(INPUT|TEXTAREA|SELECT|VIDEO|CANVAS|IFRAME|EMBED|OBJECT)$/.test(e.tagName) || e.isContentEditable) return true;
    const cs = style(window, e);
    if (cs.opacity < 0.1 || cs.visibility !== 'visible') return false;
    const alpha = /^rgba\(.*, ([\d.]+)\)$/.exec(cs.backgroundColor);
    if (!alpha || +alpha[1] > 0.6 || /url\(/.test(cs.backgroundImage)) return true;
    for (let n = e.firstChild; n; n = n.nextSibling) if (n.nodeType === 3 && /\S/.test(n.data)) return true;
    return false;
  };
  const isImage = e => e instanceof HTMLImageElement;
  const readable = img => {
    if (!img.complete || img.naturalWidth < 60 || img.naturalHeight < 16 || !source(img)) return null;
    const r = rect(img);
    return r.width >= 60 && r.height >= 16 ? img : null;
  };
  const find = e => {
    const top = path(e)[0];
    if (isImage(top)) return readable(top);
    if (!(top instanceof Element)) return null;
    const root = top.getRootNode();
    if (!root.elementsFromPoint || (root === doc && !doc.images.length)) return null;
    const all = root.elementsFromPoint(e.clientX, e.clientY);
    for (let i = 0; i < all.length && i < 10; i++) {
      if (isImage(all[i])) return readable(all[i]);
      if (covers(all[i])) return null;
    }
    return null;
  };

  // ---- the pointer over text
  let hovered = null, timer = 0, last = null, shaped = null;
  // (on the page's own element: the pointer stays the page's)
  const shape = e => {
    if (e === (shaped && shaped.e)) return;
    if (shaped) setStyle(css(shaped.e), 'cursor', shaped.was, shaped.how);
    shaped = null;
    if (!e || !(e instanceof HTMLElement)) return;
    shaped = { e, was: getStyle(css(e), 'cursor'), how: priority(css(e), 'cursor') };
    setStyle(css(e), 'cursor', 'text', 'important');
  };
  const spotted = (img, x, y) => {
    const k = known[source(img)], t = k && k.text, p = t && place(img);
    return p && x >= p.clip[0] && x <= p.clip[2] && y >= p.clip[1] && y <= p.clip[3] && over(t, inside(t, p, x, y)) ? { t, p } : null;
  };
  const look = e => {
    tellOver(e.clientX, e.clientY);
    const img = find(e);
    last = { x: e.clientX, y: e.clientY, e: path(e)[0] };
    if (img !== hovered) {
      hovered = img;
      clearTimeout(timer);
      // (not all that the pointer passes on its way)
      if (img) { timer = later(() => rest(img), 25); survey(); }
    }
    shape(img && spotted(img, last.x, last.y) ? last.e : null);
  };

  // ---- what is selected
  // { img, src, t, a, b, words: what the selection says } and its layer:
  // the marks, and the text to select, which is not seen but is where the
  // image has it: what puts something at selected text (SplashOS's points to
  // grab, screen readers) looks for it there.
  let shown = null, away = false;
  // (`away`: the pointer is not on the page. Nothing is taken from the page
  // then, and what asks for the text at a point finds it.)
  const layWords = (s, move = '', auto = away) => setCss(css(s.words), `position:absolute;left:0;top:0;width:${s.t.w}px;height:${s.t.h}px;transform-origin:0 0;transform:${move} ${s.fit};opacity:0;user-select:text;pointer-events:${auto ? 'auto' : 'none'}`);
  // Every letter as wide as in the image, in lines that lie as they do there.
  const LINE = 'position:absolute;left:0;top:0;white-space:pre;transform-origin:0 0;';
  const write = (words, t) => {
    const nodes = [], spans = [], sizes = [];
    for (let i = 0; i < t.lines.length; i++) {
      const l = t.lines[i], line = make(doc, 'div'), q = l.quad;
      const high = max(1, hypot(q[3][0] - q[0][0], q[3][1] - q[0][1]));
      // (written from the right)
      const back = l.cells.length > 1 && l.cells[1][0] < l.cells[0][0];
      sizes[i] = { line, high, css: `${LINE}height:${high}px;font:${high / 1.2}px/${high}px sans-serif;direction:${back ? 'rtl' : 'ltr'};` };
      setCss(css(line), sizes[i].css);
      nodes[i] = [];
      spans[i] = [];
      for (let k = 0; k < l.text.length; k++) {
        const span = make(doc, 'span'), node = makeText(doc, l.text[k]);
        append(span, node);
        append(line, span);
        spans[i][k] = span;
        nodes[i][k] = node;
      }
      if (l.after) append(line, nodes[i][l.text.length] = makeText(doc, l.after));
      append(words, line);
    }
    return { nodes, spans, lines: sizes, spread: () => {
      // (first all that is measured, then all that changes)
      const k = rect(words).width / t.w || 1, wide = [];
      for (let i = 0; i < spans.length; i++) {
        wide[i] = [];
        for (let j = 0; j < spans[i].length; j++) wide[i][j] = rect(spans[i][j]).width / k;
      }
      for (let i = 0; i < spans.length; i++) {
        const { line, high, css: how } = sizes[i], { quad: q, cells } = t.lines[i];
        const long = hypot(q[1][0] - q[0][0], q[1][1] - q[0][1]) || 1;
        const m = [(q[1][0] - q[0][0]) / long, (q[1][1] - q[0][1]) / long, (q[3][0] - q[0][0]) / high, (q[3][1] - q[0][1]) / high, q[0][0], q[0][1]];
        setCss(css(line), `${how}width:${long}px;transform:matrix(${m.join(',')})`);
        for (let j = 0; j < spans[i].length; j++) {
          setStyle(css(spans[i][j]), 'letter-spacing', (cells[j][1] - cells[j][0]) * long - wide[i][j] + 'px');
        }
      }
    } };
  };
  // Where a place in the text is in the layer, and the other way.
  const inLayer = (s, [i, k]) => {
    const all = s.nodes[i], n = s.t.lines[i].text.length;
    return k < n ? [all[k], 0] : [all[n - 1], s.t.lines[i].text[n - 1].length];
  };
  const inText = (s, node, offset) => {
    for (let i = 0; i < s.nodes.length; i++) {
      const letters = s.t.lines[i].text, n = letters.length;
      if (node === s.lines[i].line) return [i, min(n, offset)];
      for (let k = 0; k < n; k++) {
        if (node === s.nodes[i][k]) return [i, offset >= letters[k].length ? k + 1 : k];
        if (node === s.spans[i][k]) return [i, offset ? k + 1 : k];
      }
      if (node === s.nodes[i][n]) return [i, n];
    }
    if (node !== s.words) return null;
    const last = s.nodes.length - 1;
    return offset <= last ? [offset, 0] : [last, s.t.lines[last].text.length];
  };
  const follow = () => {
    const s = shown;
    if (!s) return;
    const p = s.img.isConnected && source(s.img) === s.src && place(s.img);
    if (!p) return close();
    // (where the layer begins depends on the page's own styles)
    const o = rect(s.host), clip = p.clip;
    const inset = [clip[1] - p.y, p.x + p.w - clip[2], p.y + p.h - clip[3], clip[0] - p.x].map(v => max(0, v) + 'px').join(' ');
    setCss(css(s.box), `position:absolute;left:${p.x - o.left}px;top:${p.y - o.top}px;width:${p.w}px;height:${p.h}px;clip-path:inset(${inset})`);
    s.fit = `scale(${p.w / s.t.w},${p.h / s.t.h})`;
    if (!s.menu) layWords(s);
  };
  const open = (img, t) => {
    close();
    const div = () => make(doc, 'div'), svg = name => makeNS(doc, 'http://www.w3.org/2000/svg', name);
    const host = make(doc, 'surf-image-text');
    setCss(css(host), 'all:initial!important;position:absolute!important;left:0!important;top:0!important;z-index:2147483647!important;pointer-events:none!important;user-select:text!important');
    const root = attach(host, { mode: 'closed' }), box = div(), words = div(), shield = div();
    const drawing = svg('svg'), mark = svg('path');
    attr(drawing, 'viewBox', `0 0 ${t.w} ${t.h}`);
    attr(drawing, 'preserveAspectRatio', 'none');
    drawing.style.cssText = 'position:absolute;width:100%;height:100%';
    mark.style.cssText = 'fill:AccentColor;fill-opacity:.4';
    // while dragging: the pointer keeps its shape, wherever it goes
    setCss(css(shield), 'position:fixed;inset:0;cursor:text;pointer-events:auto');
    append(drawing, mark);
    append(box, drawing);
    append(box, words);
    append(root, box);
    append(root, shield);
    // (a dialog or full screen is on top of everything else)
    let over = doc.documentElement;
    for (let e = img.parentElement; e; e = e.parentElement) if (e.matches(':modal, :popover-open, :fullscreen')) { over = e; break; }
    append(over, host);
    // (only places yet: nothing to select, only to mark)
    const fit = t.guess ? { nodes: [], spans: [], lines: [], spread: () => {} } : write(words, t);
    shown = { img, src: source(img), t, host, root, box, nodes: fit.nodes, spans: fit.spans, lines: fit.lines, words, shield, mark, words_said: '', a: null, b: null, fit: '' };
    shown.timer = every(follow, 300);
    follow();
    if (shown) fit.spread();
  };
  const close = () => {
    const s = shown;
    if (!s) return;
    shown = null;
    clearInterval(s.timer);
    remove(s.host);
  };
  const paint = (s, a, b) => {
    s.a = a;
    s.b = b;
    let d = '';
    for (const q of marks(s.t, a, b)) d += 'M' + q.map(p => p.join(' ')).join('L') + 'Z';
    attr(s.mark, 'd', d);
  };
  const select = (a, b) => {
    const s = shown;
    paint(s, a, b);
    if (s.t.guess) return;
    const [from, i] = inLayer(s, a), [to, k] = inLayer(s, b);
    extent(selection(window), from, i, to, k);
    s.words_said = said(selection(window));
  };
  // The user let go: the menu can offer it too.
  const selected = () => {
    const s = shown;
    if (!s) return;
    setCss(css(s.shield), 'display:none');
    if (!s.words_said) return close();
    const out = [];
    for (const [i, from, to] of parts(s.t, s.a, s.b)) {
      const at = s.t.from[i], places = s.t.at[i];
      out[out.length] = [cut(s.t.all, at + places[from], at + places[to]), s.t.lines[i].goes_on];
    }
    // (for a translation: it can come when something else is selected)
    offers[++offered] = { img: s.img, src: s.src, t: s.t, parts: parts(s.t, s.a, s.b) };
    delete offers[offered - 8];
    report(string({ n: offered, text: s.words_said, parts: out, all: s.t.all }));
  };

  // ---- translations: in the place of the text, line by line
  // laid[n]: { img, src, t, parts, host, box, blocks: [{ e, quads }] }
  const offers = none(null), laid = none(null);
  let offered = 0, over_now = 0, watching = 0;
  const matrix = (q, x, y) => {
    const w = hypot(q[1][0] - q[0][0], q[1][1] - q[0][1]) || 1, h = hypot(q[3][0] - q[0][0], q[3][1] - q[0][1]) || 1;
    const ux = (q[1][0] - q[0][0]) / w, uy = (q[1][1] - q[0][1]) / w, vx = (q[3][0] - q[0][0]) / h, vy = (q[3][1] - q[0][1]) / h;
    return `matrix(${ux},${uy},${vx},${vy},${q[0][0] + ux * x + vx * y},${q[0][1] + uy * x + vy * y})`;
  };
  // As splash-ocr-client's `flow`: the pieces over the slots, as large as the
  // old text was or as fits. [size, [[slot, row, rows, from, to]]]
  const flow = (pieces, widths, space, slots) => {
    let low = Infinity;
    for (let i = 0; i < slots.length; i++) low = min(low, slots[i].h);
    const at = size => {
      const out = [], used = [];
      let next = 0;
      for (let i = 0; i < slots.length; i++) {
        const rows = max(1, (slots[i].h / size / 1.12) | 0);
        used[i] = 0;
        for (let row = 0; row < rows; row++) {
          const from = next;
          for (let x = 0; next < pieces.length && x + widths[next] * size <= slots[i].w; next++) x += (widths[next] + (pieces[next][1] ? space : 0)) * size;
          if (from < next) { out[out.length] = [i, row, 0, from, next]; used[i]++; }
        }
      }
      for (let i = 0; i < out.length; i++) out[i][2] = used[out[i][0]];
      return next === pieces.length ? out : null;
    };
    let small = low * 0.02, large = low * 0.76, all = at(large);
    if (all) return [large, all];
    for (let i = 0; i < 16; i++) {
      const size = (small + large) / 2;
      if (at(size)) small = size; else large = size;
    }
    return [small, at(small) || []];
  };
  const FONT = 'sans-serif', rgb = c => `rgb(${c[0]},${c[1]},${c[2]})`;
  // Of all pieces, in letters of size 1; the last one is a space.
  const measure = (box, t, pieces) => {
    const line = make(doc, 'div'), spans = [], out = [];
    setCss(css(line), `position:absolute;left:0;top:0;white-space:pre;visibility:hidden;font:500 100px ${FONT}`);
    for (let i = 0; i <= pieces.length; i++) {
      append(spans[i] = make(doc, 'span'), makeText(doc, i < pieces.length ? pieces[i][0] : '\u00a0'));
      append(line, spans[i]);
    }
    append(box, line);
    const k = rect(box).width / t.w || 1;
    for (let i = 0; i < spans.length; i++) out[i] = rect(spans[i]).width / k / 100;
    remove(line);
    return out;
  };
  // (the reader is off by a degree at times)
  const straight = q => {
    if (abs(q[1][1] - q[0][1]) > 0.035 * abs(q[1][0] - q[0][0])) return q;
    const l = (q[0][0] + q[3][0]) / 2, r = (q[1][0] + q[2][0]) / 2, t = (q[0][1] + q[1][1]) / 2, b = (q[2][1] + q[3][1]) / 2;
    return [[l, t], [r, t], [r, b], [l, b]];
  };
  const block = (box, o, b, back) => {
    const { t } = o, quads = [], slots = [], lines = [], all = make(doc, 'div');
    for (let i = b.parts[0]; i < b.parts[1]; i++) {
      const p = o.parts[i], l = t.lines[p[0]], q = l.quad;
      let from = 1, to = 0;
      for (let k = p[1]; k < p[2]; k++) { from = min(from, l.cells[k][0]); to = max(to, l.cells[k][1]); }
      const quad = quads[quads.length] = [on(q, from, 0), on(q, to, 0), on(q, to, 1), on(q, from, 1)];
      // new text has one slot for all that is on the same row
      const old = slots[slots.length - 1], u = old ? along(old.quad, on(quad, 0, 0.5))[0] : 0, v = old ? along(old.quad, on(quad, 0.5, 0.5))[1] : 0;
      const near = old && 1 + 1.5 * hypot(old.quad[3][0] - old.quad[0][0], old.quad[3][1] - old.quad[0][1]) / hypot(old.quad[1][0] - old.quad[0][0], old.quad[1][1] - old.quad[0][1]);
      if (old && u >= 0.5 && u < near && v >= 0.2 && v < 0.8) old.quad = [old.quad[0], quad[1], quad[2], old.quad[3]];
      else slots[slots.length] = { quad, ink: l.ink };
      // what is behind the line, over the old letters: as it is above them,
      // and more and more as it is below
      const long = hypot(q[1][0] - q[0][0], q[1][1] - q[0][1]), h = hypot(q[3][0] - q[0][0], q[3][1] - q[0][1]);
      const dx = h * 0.1, dy = h * 0.06, n = l.paper.length;
      const size = `position:absolute;left:0;top:0;width:${long * (to - from) + 2 * dx}px;height:${h + 2 * dy}px;border-radius:${h * 0.12}px;`;
      for (let side = 0; side < 2; side++) {
        const e = make(doc, 'div');
        let paper = rgb(l.paper[0][side]);
        if (n > 1) {
          paper = 'linear-gradient(to right';
          for (let k = 0; k < n; k++) paper += `,${rgb(l.paper[k][side])} ${((k + 0.5) / n - from) * long + dx}px`;
          paper += ')';
        }
        setCss(css(e), `${size}background:${paper};${side ? 'mask-image:linear-gradient(transparent,#000);' : ''}transform-origin:0 0;transform:${matrix(quad, -dx, -dy)}`);
        append(all, e);
      }
    }
    for (let i = 0; i < slots.length; i++) {
      const q = slots[i].quad = straight(slots[i].quad);
      slots[i].w = hypot(q[1][0] - q[0][0], q[1][1] - q[0][1]);
      slots[i].h = hypot(q[3][0] - q[0][0], q[3][1] - q[0][1]);
    }
    const widths = measure(box, t, b.words), [size, rows] = flow(b.words, widths, widths[b.words.length], slots);
    for (let i = 0; i < rows.length; i++) {
      const at = rows[i][0], row = rows[i][1], of = rows[i][2], from = rows[i][3], to = rows[i][4], s = slots[at], e = make(doc, 'div'), high = s.h / of;
      let said = '';
      for (let k = from; k < to; k++) said += b.words[k][0] + (b.words[k][1] && k + 1 < to ? ' ' : '');
      append(e, makeText(doc, said));
      setCss(css(e), `position:absolute;left:0;top:0;width:${s.w}px;height:${high}px;white-space:pre;font:500 ${size}px/${high}px ${FONT};color:${rgb(s.ink)};direction:${back ? 'rtl' : 'ltr'};text-align:${slots.length > 1 ? 'start' : 'center'};transform-origin:0 0;transform:${matrix(s.quad, 0, row * high)}`);
      append(all, e);
      lines[i] = { e, w: s.w, at: matrix(s.quad, 0, row * high) };
    }
    append(box, all);
    // never out of its place
    for (let i = 0; i < lines.length; i++) {
      const { e, w, at } = lines[i], wide = full(e);
      if (wide > w + 1) setStyle(css(e), 'transform', `${at} scaleX(${w / wide})`);
    }
    return { e: all, quads };
  };
  // Something of the page is over it now (a bar that stays while scrolling).
  const covered = (img, x, y) => {
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return false;
    const root = img.getRootNode(), all = root === doc ? point(doc, x, y) : root.elementsFromPoint(x, y);
    for (let i = 0; i < all.length && i < 10; i++) {
      if (all[i] === img) return false;
      if (covers(all[i])) return true;
    }
    return false;
  };
  const place_laid = () => {
    let some = false;
    for (const n in laid) {
      const o = laid[n];
      if (!o.img.isConnected || source(o.img) !== o.src) { lift(n); continue; }
      some = true;
      const p = place(o.img);
      if (!p) { setCss(css(o.box), 'display:none'); continue; }
      const b = rect(o.host), c = p.clip;
      const kx = p.w / o.t.w, ky = p.h / o.t.h, cut_off = (v, k) => `${max(0, v) / k}px`;
      const inset = `${cut_off(c[1] - p.y, ky)} ${cut_off(p.x + p.w - c[2], kx)} ${cut_off(p.y + p.h - c[3], ky)} ${cut_off(c[0] - p.x, kx)}`;
      setCss(css(o.box), `position:absolute;left:${p.x - b.left}px;top:${p.y - b.top}px;width:${o.t.w}px;height:${o.t.h}px;transform-origin:0 0;transform:scale(${kx},${ky});clip-path:inset(${inset})`);
      for (let i = 0; i < o.blocks.length; i++) {
        const q = o.blocks[i].quads[0], m = on(q, 0.5, 0.5);
        setCss(css(o.blocks[i].e), covered(o.img, p.x + m[0] * p.w / o.t.w, p.y + m[1] * p.h / o.t.h) ? 'display:none' : '');
      }
    }
    if (!some) { clearInterval(watching); watching = 0; }
  };
  const lift = n => {
    const o = laid[n];
    if (!o) return;
    delete laid[n];
    remove(o.host);
    if (over_now === +n) { over_now = 0; report(string({ over: 0 })); }
  };
  const lay = (n, blocks, back) => {
    const o = offers[n];
    delete offers[n];
    if (!o || !o.img.isConnected || source(o.img) !== o.src || !place(o.img)) return;
    // an older one in the same place goes
    for (const old in laid) {
      if (laid[old].img !== o.img) continue;
      let same = false;
      for (let i = 0; i < o.parts.length; i++) for (let k = 0; k < laid[old].parts.length; k++) if (o.parts[i][0] === laid[old].parts[k][0]) same = true;
      if (same) lift(old);
    }
    if (shown && shown.img === o.img) { close(); forget(selection(window)); }
    const host = make(doc, 'surf-image-text'), root = attach(host, { mode: 'closed' }), box = make(doc, 'div');
    setCss(css(host), 'all:initial!important;position:absolute!important;left:0!important;top:0!important;z-index:2147483646!important;pointer-events:none!important;user-select:none!important');
    setCss(css(box), `position:absolute;width:${o.t.w}px;height:${o.t.h}px`);
    append(root, box);
    let top = doc.documentElement;
    for (let e = o.img.parentElement; e; e = e.parentElement) if (e.matches(':modal, :popover-open, :fullscreen')) { top = e; break; }
    append(top, host);
    const l = laid[n] = { img: o.img, src: o.src, t: o.t, parts: o.parts, host, box, blocks: [] };
    for (let i = 0; i < blocks.length; i++) l.blocks[i] = block(box, o, blocks[i], back);
    place_laid();
    if (!watching) watching = every(place_laid, 300);
    if (last) tellOver(last.x, last.y);
  };
  // For the menu: is the pointer over one?
  const tellOver = (x, y) => {
    let now = 0;
    for (const n in laid) {
      const o = laid[n], p = place(o.img);
      if (!p || x < p.clip[0] || x > p.clip[2] || y < p.clip[1] || y > p.clip[3]) continue;
      const at = inside(o.t, p, x, y);
      for (let i = 0; i < o.blocks.length; i++) for (let k = 0; k < o.blocks[i].quads.length; k++) {
        const [u, v] = along(o.blocks[i].quads[k], at);
        if (u >= 0 && u <= 1 && v >= -0.2 && v <= 1.2) now = +n;
      }
    }
    if (now !== over_now) { over_now = now; report(string({ over: now })); }
  };
  // The browser says: { n, busy }, { n, blocks, back } or { n, away }.
  const told = json => {
    const v = parse(json);
    if (v.blocks) lay(v.n, v.blocks, v.back);
    else if (v.away) lift(v.n);
    const s = shown, o = offers[v.n];
    if (!s) return;
    if (s.pulse) { remove(s.pulse); s.pulse = null; }
    if (!v.busy || !o || o.img !== s.img) return;
    // it takes a moment
    const a = s.pulse = makeNS(doc, 'http://www.w3.org/2000/svg', 'animate');
    attr(a, 'attributeName', 'fill-opacity');
    attr(a, 'values', '.4;.12;.4');
    attr(a, 'dur', '1.2s');
    attr(a, 'repeatCount', 'indefinite');
    append(s.mark, a);
  };

  // For the menu to be about the selection, one of its letters must be where
  // the pointer is (that can be between two lines).
  const under = (s, x, y) => {
    const [[i, k0]] = parts(s.t, s.a, s.b), node = s.nodes[i][k0], letter = new Range();
    rangeFrom(letter, node, 0);
    rangeTo(letter, node, s.t.lines[i].text[k0].length);
    const r = rangeRect(letter), o = rect(s.words), k = 8;
    const to = (p, from, size, origin) => p - origin - (from + size / 2 - origin) * k;
    s.menu = true;
    layWords(s, `translate(${to(x, r.x, r.width, o.x)}px,${to(y, r.y, r.height, o.y)}px) scale(${k})`, true);
  };
  const marked = (x, y) => {
    const s = shown, p = s && s.a && !s.t.guess && place(s.img);
    if (!p) return false;
    const at = inside(s.t, p, x, y);
    return marks(s.t, s.a, s.b).some(q => { const [u, v] = along(q, at); return u >= 0 && u <= 1 && v >= -0.35 && v <= 1.35; }); // (between two lines too)
  };

  // ---- the drag
  // { img, k, x, y, to, id, target, moved, begun, held, times }. It may begin
  // before the image is read: it marks the places then, and what it selects
  // comes when the letters are known.
  let press = null, late = null, swallow = false;
  const begin = d => {
    const t = d.k.text, p = t && place(d.img);
    if (!p) return false;
    if (!d.from) {
      // (the places that were known first can be a little off)
      const n = nearest(t, inside(t, p, d.x, d.y));
      if (!n || n.away > n.high * (d.held ? 1 : 0.25)) return false;
    }
    if (d.from && shown && shown.img === d.img) setCss(css(shown.shield), 'position:fixed;inset:0;cursor:text;pointer-events:auto');
    else { d.from = null; open(d.img, t); }
    if (!shown) return false;
    d.begun = true;
    d.a = d.from || near(t, inside(t, p, d.x, d.y));
    // what the page began with this press, it stops
    if (!d.held && d.target && d.target.dispatchEvent) d.target.dispatchEvent(new PointerEvent('pointercancel', { bubbles: true, composed: true, pointerId: d.id, pointerType: 'mouse', isPrimary: true }));
    d.held = true;
    return true;
  };
  // The button is up: it is selected now, or once the letters are known.
  const finish = d => {
    if (!(d.begun && shown && shown.t.guess)) return selected();
    setCss(css(shown.shield), 'display:none');
    late = d;
  };
  const extend = d => {
    if (!shown) return;
    const p = place(shown.img);
    if (p) select(d.a, near(shown.t, inside(shown.t, p, d.to[0], d.to[1])));
  };
  const times = (d, n) => {
    const t = d.k.text, p = t && place(d.img), at = p && inside(t, p, d.x, d.y);
    if (!at || !over(t, at)) return false;
    const [a, b] = n === 2 ? word(t, at) : (i => [[i, 0], [i, t.lines[i].text.length]])(nearest(t, at).i);
    open(d.img, t);
    if (!shown) return false;
    select(a, b);
    selected();
    return true;
  };
  const arrived = k => {
    const d = press && press.k === k ? press : late && late.k === k ? late : null;
    if (d && d.times > 1) { if (k.done) times(d, d.times); }
    else if (d && d.moved) {
      // (what was marked is marked anew, with what is known now)
      if (shown && shown.t.guess) close();
      d.begun = false;
      if (begin(d)) {
        extend(d);
        if (d === late) { if (k.done) selected(); else finish(d); }
      } else if (k.done && d === press && d.held) press = null;
    }
    if (d === late && k.done) late = null;
    if (hovered && last && !press && known[source(hovered)] === k) shape(spotted(hovered, last.x, last.y) ? last.e : null);
  };

  const pointer = here => {
    if (away !== here) return;
    away = !here;
    if (shown) layWords(shown);
  };
  const hear = (name, f) => addEventListener(name, e => { if (e.isTrusted) f(e); }, true);
  hear('pointerdown', e => {
    pointer(true);
    press = late = null;
    swallow = false;
    if (shown && shown.t.guess) close();
    if (e.pointerType === 'touch') return;
    if (e.button === 2) tellOver(e.clientX, e.clientY);
    if (e.button === 2 && marked(e.clientX, e.clientY)) {
      // the menu is about the text, not about the image or link below
      const s = shown;
      under(s, e.clientX, e.clientY);
      press = { menu: true };
      later(() => { s.menu = false; layWords(s); if (press && press.menu) press = null; }, 500);
      return;
    }
    if (e.button !== 0 || e.ctrlKey || e.altKey || e.metaKey) return;
    const img = find(e);
    if (!img) return;
    const k = want(img), more = e.shiftKey && shown && shown.img === img && shown.a;
    if ((k.done || k.all) && !more && !spotted(img, e.clientX, e.clientY)) return;
    if (e.shiftKey && !more) return;
    press = { img, k, x: e.clientX, y: e.clientY, to: null, id: e.pointerId, target: path(e)[0], from: more || null, moved: false, begun: false, times: 1 };
  });
  hear('mousedown', e => {
    if (!press) return;
    // no dragging of the image or link, and no selecting of what is around it
    e.preventDefault();
    if (press.menu) return;
    press.times = min(3, e.detail);
    const active = doc.activeElement;
    if (active && active !== doc.body && active.blur && !active.contains(press.target)) active.blur();
    if (press.from) {
      press.to = [e.clientX, e.clientY];
      press.moved = true;
      if (begin(press)) extend(press);
    } else if (!shown) forget(selection(window));
    if (press.times > 1 && press.k.done && times(press, press.times)) { swallow = true; press = null; }
  });
  const move = e => {
    const d = press;
    if (!d || d.menu) return false;
    if (e.pointerType && !(e.buttons & 1)) { press = null; finish(d); return false; }
    d.to = [e.clientX, e.clientY];
    if (!d.moved && hypot(d.to[0] - d.x, d.to[1] - d.y) > 3) {
      d.moved = true;
      if (d.k.text ? !begin(d) && d.k.all : d.k.done) press = null;
    }
    if (!d.begun) return false;
    if (e.pointerType) extend(d);
    return true;
  };
  hear('pointermove', e => {
    pointer(true);
    if (e.pointerType === 'touch') return;
    if (move(e)) stop(e);
    else if (!e.buttons) look(e);
  });
  hear('mousemove', e => { if (press && press.begun) stop(e); });
  hear('pointerup', e => {
    const d = press;
    if (!d || d.menu || e.button !== 0) return;
    press = null;
    if (d.begun) {
      d.to = [e.clientX, e.clientY];
      extend(d);
      finish(d);
      stop(e);
      swallow = true;
    } else if (d.moved || (d.times > 1 && !d.k.done)) {
      late = d;
      swallow = true;
    } else if (shown) forget(selection(window)); // only a click: it is the page's
    if (swallow) later(() => { swallow = false; }, 50);
  });
  const gone = () => { const d = press; press = null; if (d && d.begun) finish(d); };
  hear('pointercancel', gone);
  hear('blur', e => { if (e.target === window) gone(); });
  for (const name of ['click', 'dblclick']) {
    hear(name, e => {
      if (!swallow || e.button !== 0) return;
      e.preventDefault();
      stop(e);
    });
  }
  // (the document can stay, for Back)
  hear('pagehide', () => {
    if (over_now) { over_now = 0; report(string({ over: 0 })); }
    for (const src in known) if (!known[src].done) { ask(string({ gone: known[src].id })); delete known[src]; count--; }
  });
  hear('dragstart', e => { if (press && !press.menu) e.preventDefault(); });
  hear('pointerout', e => { if (!e.relatedTarget && !press) { hovered = null; shape(null); pointer(false); } });

  doc.addEventListener('selectionchange', () => {
    const s = shown;
    if (!s || (press && press.begun)) return;
    const now = said(selection(window));
    if (now === s.words_said) return;
    // another part of the same text (a point at its end was dragged)
    const of = now && within(s.root);
    const a = of && anchor(of) && inText(s, anchor(of), anchorAt(of)), b = a && inText(s, focus(of), focusAt(of));
    if (!b || (a[0] === b[0] && a[1] === b[1])) return close();
    paint(s, a, b);
    s.words_said = now;
    selected();
  }, true);
  // only the words: how they look here is nothing to paste
  hear('copy', e => {
    if (!shown || !shown.words_said || said(selection(window)) !== shown.words_said) return;
    setData(e.clipboardData, 'text/plain', shown.words_said);
    e.preventDefault();
    stop(e);
  });
  const moved = () => { if (shown) follow(); if (hovered) survey(); if (watching) place_laid(); };
  addEventListener('scroll', moved, { capture: true, passive: true });
  addEventListener('resize', moved);
  return told;
})
