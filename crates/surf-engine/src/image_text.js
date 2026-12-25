// Text in images can be selected as the page's own: drag over it, or click
// twice (a word) or three times (the line). `ask(json, answer)` has an image
// read and says which request that is; `ask('{"first": request}')` puts that one
// before all others (`gone`: nobody waits for it now). `report(json)` tells what is selected.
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

  const want = img => {
    const src = source(img);
    const now = known[src];
    // (one that waits for others: the pointer is on it again)
    if (now && !now.done) ask(string({ first: now.id }));
    if (now) return now;
    if (++count > 300) {
      // the one that was read longest ago
      for (const old in known) if (known[old].done) { delete known[old]; count--; break; }
    }
    const k = known[src] = { text: null, done: false, id: 0 };
    k.id = ask(string({ src }), json => {
      const v = json ? parse(json) : null;
      if (!v) {
        // too many others went first; again when the pointer is still here
        if (known[src] === k) { delete known[src]; count--; }
        if (hovered === img) later(() => rest(img), 400);
        if (press && press.k === k) press = null;
        return;
      }
      k.done = true;
      if (v.lines && v.lines.length) k.text = text(v);
      arrived(k);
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
    const img = find(e);
    last = { x: e.clientX, y: e.clientY, e: path(e)[0] };
    if (img !== hovered) {
      hovered = img;
      clearTimeout(timer);
      // (not all that the pointer passes on its way)
      if (img) timer = later(() => rest(img), 80);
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
    const fit = write(words, t);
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
    const s = shown, [from, i] = inLayer(s, a), [to, k] = inLayer(s, b);
    paint(s, a, b);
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
    report(string({ text: s.words_said, parts: out }));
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
    const s = shown, p = s && s.a && place(s.img);
    if (!p) return false;
    const at = inside(s.t, p, x, y);
    return marks(s.t, s.a, s.b).some(q => { const [u, v] = along(q, at); return u >= 0 && u <= 1 && v >= -0.35 && v <= 1.35; }); // (between two lines too)
  };

  // ---- the drag
  // { img, k, x, y, to, id, target, moved, begun, times }. It may begin
  // before the image is read; what it selects comes when that is done.
  let press = null, late = null, swallow = false;
  const begin = d => {
    const t = d.k.text, p = t && place(d.img);
    if (!p || !(d.from || over(t, inside(t, p, d.x, d.y)))) return false;
    if (d.from && shown && shown.img === d.img) setCss(css(shown.shield), 'position:fixed;inset:0;cursor:text;pointer-events:auto');
    else { d.from = null; open(d.img, t); }
    if (!shown) return false;
    d.begun = true;
    d.a = d.from || near(t, inside(t, p, d.x, d.y));
    // what the page began with this press, it stops
    if (d.target && d.target.dispatchEvent) d.target.dispatchEvent(new PointerEvent('pointercancel', { bubbles: true, composed: true, pointerId: d.id, pointerType: 'mouse', isPrimary: true }));
    return true;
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
    if (d && d.times > 1) times(d, d.times);
    else if (d && d.moved && begin(d)) {
      extend(d);
      if (d === late) selected();
    }
    if (d === late) late = null;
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
    if (e.pointerType === 'touch') return;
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
    if (k.done && !more && !spotted(img, e.clientX, e.clientY)) return;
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
    if (e.pointerType && !(e.buttons & 1)) { press = null; selected(); return false; }
    d.to = [e.clientX, e.clientY];
    if (!d.moved && hypot(d.to[0] - d.x, d.to[1] - d.y) > 3) {
      d.moved = true;
      if (d.k.done && !begin(d)) press = null;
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
      selected();
      stop(e);
      swallow = true;
    } else if (d.moved || (d.times > 1 && !d.k.done)) {
      late = d;
      swallow = true;
    } else if (shown) forget(selection(window)); // only a click: it is the page's
    if (swallow) later(() => { swallow = false; }, 50);
  });
  const gone = () => { if (press && press.begun) selected(); press = null; };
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
  addEventListener('scroll', () => { if (shown) follow(); }, { capture: true, passive: true });
  addEventListener('resize', () => { if (shown) follow(); });
})
