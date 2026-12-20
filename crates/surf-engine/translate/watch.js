// In every page: says what language it is in, and lets Surf start page.js.
(function (report) {
  const tell = data => report(JSON.stringify(data));
  document.addEventListener('surf-translate', e => {
    if (typeof e.detail === 'function') { e.stopImmediatePropagation(); e.detail(tell); }
  });
  const page = () => setTimeout(() => {
    if (!document.body) return;
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let text = '', seen = 0;
    while (text.length < 2000 && seen++ < 4000 && walker.nextNode()) {
      const n = walker.currentNode, t = n.data.trim();
      if (t.length > 2 && !/^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|CODE|PRE)$/i.test(n.parentNode.nodeName)) text += t + ' ';
    }
    const meta = document.querySelector('meta[http-equiv="content-language" i]');
    tell({ kind: 'page', lang: document.documentElement.lang || (meta && meta.content) || '', text: text.slice(0, 2000) });
  }, 400);
  if (document.readyState === 'complete') page(); else window.addEventListener('load', page);
})
