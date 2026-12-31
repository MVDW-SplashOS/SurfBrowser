// Surf's reader view: the page's article (found by Mozilla's Readability)
// in a plain layout, in place of the page. Built with DOM calls only (no
// innerHTML), so pages with Trusted Types allow it; styled with a
// constructed style sheet, which a page's CSP does not block.
// Returns "ok", or "none" when no article is found.
function surfReaderView(dark) {
  const article = new Readability(document.cloneNode(true), {
    serializer: (el) => el,
  }).parse();
  if (!article || !article.content) {
    return "none";
  }
  window.stop();
  const make = (tag, props, children) => {
    const el = document.createElement(tag);
    Object.assign(el, props || {});
    for (const c of children || []) {
      el.append(c);
    }
    return el;
  };
  const words = (article.textContent || "").trim().split(/\s+/).length;
  const minutes = Math.max(1, Math.round(words / 230));
  const meta = [article.siteName, article.byline, minutes + " min read"]
    .filter((s) => s && String(s).trim())
    .join(" · ");

  let size = 20;
  const smaller = make("button", { textContent: "A−", title: "Smaller Text" });
  const larger = make("button", { textContent: "A+", title: "Larger Text" });
  const themes = ["light", "sepia", "dark"].map((t) =>
    make("button", {
      className: "theme " + t,
      title: t[0].toUpperCase() + t.slice(1),
      ariaLabel: t,
    })
  );
  const bar = make("div", { className: "surf-reader-bar" }, [
    smaller,
    larger,
    make("span", { className: "gap" }),
    ...themes,
  ]);
  const content = document.adoptNode(article.content);
  const body = make("body", { className: dark ? "dark" : "light" }, [
    bar,
    make("main", {}, [
      make("p", { className: "meta", textContent: meta }),
      make("h1", { textContent: article.title || document.title }),
      content,
    ]),
  ]);
  const setSize = (s) => {
    size = Math.min(36, Math.max(12, s));
    body.style.setProperty("--size", size + "px");
  };
  setSize(size);
  smaller.addEventListener("click", () => setSize(size - 2));
  larger.addEventListener("click", () => setSize(size + 2));
  themes.forEach((b, i) =>
    b.addEventListener("click", () => {
      body.className = ["light", "sepia", "dark"][i];
    })
  );

  const head = make("head", {}, [
    make("title", { textContent: article.title || document.title }),
    make("meta", { name: "viewport", content: "width=device-width" }),
  ]);
  const html = make("html", { lang: article.lang || document.documentElement.lang || "" }, [head, body]);
  if (article.dir) {
    html.dir = article.dir;
  }
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    html { all: initial; display: block; }
    body { display: block; margin: 0; --size: 20px;
      font: var(--size)/1.6 "Noto Serif", "DejaVu Serif", Georgia, serif;
      background: var(--bg); color: var(--fg); min-height: 100vh; }
    body.light { --bg: #fff; --fg: #1d1d1d; --dim: #666; --link: #1c5fb0; --line: #ddd; }
    body.sepia { --bg: #f4ecd8; --fg: #3b2f1e; --dim: #7a6a52; --link: #6d4a1e; --line: #d9ccb0; }
    body.dark { --bg: #1e1e1e; --fg: #dedede; --dim: #9a9a9a; --link: #7fb3f0; --line: #3a3a3a; }
    main { display: block; max-width: 38em; margin: 0 auto; padding: 1em 1.5em 4em; }
    main * { max-width: 100%; }
    h1 { font-size: 1.8em; line-height: 1.25; margin: .3em 0 1em; }
    h2, h3, h4 { line-height: 1.3; }
    .meta { color: var(--dim); font: 0.75em/1.4 sans-serif; margin: 2em 0 0; }
    a { color: var(--link); }
    img, video, figure { height: auto; display: block; margin: 1em auto; }
    figcaption { color: var(--dim); font-size: .8em; text-align: center; }
    pre, code { font: .85em/1.5 monospace; white-space: pre-wrap; }
    blockquote { margin: 1em 0; padding-left: 1em; border-left: 3px solid var(--line); color: var(--dim); }
    table { border-collapse: collapse; } td, th { border: 1px solid var(--line); padding: .3em .5em; }
    .surf-reader-bar { position: sticky; top: 0; display: flex; gap: 6px; align-items: center;
      padding: 6px 12px; background: var(--bg); border-bottom: 1px solid var(--line);
      font: 14px sans-serif; z-index: 1; }
    .surf-reader-bar .gap { flex: 1; }
    .surf-reader-bar button { font: 700 14px sans-serif; color: var(--fg); height: 34px; box-sizing: border-box;
      background: color-mix(in srgb, currentColor 10%, transparent); border: 0; border-radius: 9px;
      padding: 6px 12px; cursor: pointer; }
    .surf-reader-bar button:hover { background: color-mix(in srgb, currentColor 15%, transparent); }
    .surf-reader-bar .theme { width: 24px; height: 24px; border: 1px solid var(--line); border-radius: 50%; padding: 0; }
    .surf-reader-bar .theme.light { background: #fff; }
    .surf-reader-bar .theme.sepia { background: #f4ecd8; }
    .surf-reader-bar .theme.dark { background: #1e1e1e; }
  `);
  document.replaceChild(html, document.documentElement);
  document.adoptedStyleSheets = [sheet];
  window.scrollTo(0, 0);
  return "ok";
}
