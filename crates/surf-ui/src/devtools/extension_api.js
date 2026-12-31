// chrome.devtools for an extension's devtools page and its panels, which are
// frames in that page (an extension may reach from one into the other).
// `TAB` and `THEME` come before this; `__surfDevtools` is Surf's ear, and
// `__surfTell` what it calls.
(() => {
  const give = (api) => {
    const chrome = (globalThis.chrome ??= {});
    Object.defineProperty(chrome, 'devtools', { value: api, configurable: true, enumerable: true });
    if (globalThis.browser && globalThis.browser !== chrome) {
      try {
        Object.defineProperty(globalThis.browser, 'devtools', { value: api, configurable: true });
      } catch {}
    }
  };
  // (also while it is empty still: when a script looks into it by then, the
  // page that comes gets the same window, and this does not run again)
  if (window !== top) {
    try {
      if (top.__surfApi) give(top.__surfApi);
    } catch {} // (another site's frame)
    return;
  }
  if (location.protocol !== 'chrome-extension:') return;

  const waiting = new Map();
  let last = 0;
  const ask = (method, params, done) => {
    const id = ++last;
    if (done) waiting.set(id, done);
    __surfDevtools(JSON.stringify({ id, method, params }));
  };
  const event = (first) => {
    const heard = new Set();
    return {
      api: {
        addListener(f) {
          if (!heard.size) first?.();
          heard.add(f);
        },
        removeListener: (f) => void heard.delete(f),
        hasListener: (f) => heard.has(f),
        hasListeners: () => heard.size > 0,
      },
      tell(...args) {
        for (const f of [...heard]) {
          try {
            f(...args);
          } catch (e) {
            console.error(e);
          }
        }
      },
    };
  };
  const events = {
    navigated: event(),
    finished: event(() => ask('watchRequests')),
    selected: event(),
    resource: event(),
    committed: event(),
    profiling: event(),
    profiled: event(),
    source: event(),
    theme: null,
    open: null,
  };

  // ---- panels ----

  const views = new Map();
  const frameOf = (view) => {
    if (view.frame || !view.page) return view.frame;
    const frame = (view.frame = document.createElement('iframe'));
    frame.style.cssText =
      'position:fixed;inset:0;width:100%;height:100%;border:0;margin:0;z-index:2147483647;display:none';
    frame.addEventListener('load', () => {
      view.loaded = true;
      if (view.showing) view.shown.tell(frame.contentWindow);
    });
    frame.src = new URL(view.page, location.origin + '/').href;
    document.documentElement.append(frame);
    return frame;
  };
  const show = (number, on) => {
    const view = views.get(number);
    if (!view || view.showing === on) return;
    view.showing = on;
    const frame = frameOf(view);
    if (frame) frame.style.display = on ? 'block' : 'none';
    if (!on) view.hidden.tell();
    else if (!frame || view.loaded) view.shown.tell(frame?.contentWindow);
  };
  const view = (page) => {
    const made = { number: views.size + 1, page, shown: event(), hidden: event(), search: event(), buttons: [] };
    views.set(made.number, made);
    return made;
  };
  const createSidebarPane = (where) => (title, done) => {
    const pane = view(null);
    ask('createPane', { number: pane.number, title, where }, () =>
      done?.({
        onShown: pane.shown.api,
        onHidden: pane.hidden.api,
        setHeight() {},
        setPage(page) {
          pane.frame?.remove();
          Object.assign(pane, { frame: null, loaded: false, page });
          ask('paneShows', { number: pane.number, page: true });
          if (pane.showing) frameOf(pane).style.display = 'block';
        },
        setObject(object, name, then) {
          ask('paneShows', { number: pane.number, object, name }, () => then?.());
        },
        setExpression(expression, name, then) {
          ask('paneShows', { number: pane.number, expression, name }, () => then?.());
        },
      }),
    );
  };

  // ---- what the page has ----

  const resource = (r) => ({
    url: r.url,
    type: r.type,
    getContent: (done) => ask('resourceContent', r, (text, encoding) => done(text, encoding)),
    setContent: (text, commit, done) =>
      done?.({ isError: true, code: 'E_NOTSUPPORTED', description: 'Not supported', details: [] }),
  });
  const request = (entry, id) => ({
    ...entry,
    getContent: (done) => ask('requestContent', { id }, (text, encoding) => done(text, encoding)),
  });

  const api = {
    inspectedWindow: {
      tabId: TAB,
      eval(expression, options, done) {
        if (typeof options === 'function') [options, done] = [undefined, options];
        ask('eval', { expression: String(expression), options: options ?? {} }, (value, error) => done?.(value, error));
      },
      reload(options) {
        ask('reload', typeof options === 'string' ? { userAgent: options } : (options ?? {}));
      },
      getResources: (done) => ask('resources', {}, (list) => done(list.map(resource))),
      onResourceAdded: events.resource.api,
      onResourceContentCommitted: events.committed.api,
    },
    network: {
      getHAR: (done) => ask('har', {}, (log) => done(log)),
      onRequestFinished: events.finished.api,
      onNavigated: events.navigated.api,
    },
    panels: {
      themeName: THEME,
      create(title, icon, page, done) {
        const panel = view(page);
        const made = {
          onShown: panel.shown.api,
          onHidden: panel.hidden.api,
          onSearch: panel.search.api,
          show: () => ask('showPanel', { number: panel.number }),
          createStatusBarButton(image, tooltip, disabled) {
            const clicked = event();
            const number = panel.buttons.push(clicked);
            const tell = () => ask('button', { panel: panel.number, number, tooltip, disabled: !!disabled });
            tell();
            return {
              onClicked: clicked.api,
              update(newImage, newTooltip, newDisabled) {
                tooltip = newTooltip ?? tooltip;
                disabled = newDisabled ?? disabled;
                tell();
              },
            };
          },
        };
        ask('createPanel', { number: panel.number, title, icon }, () => done?.(made));
      },
      elements: { createSidebarPane: createSidebarPane('elements'), onSelectionChanged: events.selected.api },
      sources: { createSidebarPane: createSidebarPane('sources'), onSelectionChanged: events.source.api },
      setOpenResourceHandler: (f) => void (events.open = f),
      setThemeChangeHandler: (f) => void (events.theme = f),
      openResource(url, line, column, done) {
        if (typeof column === 'function') [column, done] = [0, column];
        ask('openResource', { url, line: line ?? 0, column: column ?? 0 }, () => done?.());
      },
    },
    performance: { onProfilingStarted: events.profiling.api, onProfilingStopped: events.profiled.api },
    recorder: {
      registerRecorderExtensionPlugin: async () => {},
      unregisterRecorderExtensionPlugin: async () => {},
      createView: async () => ({ onShown: event().api, onHidden: event().api, show() {} }),
    },
  };

  globalThis.__surfTell = (m) => {
    if (m.id) {
      const done = waiting.get(m.id);
      waiting.delete(m.id);
      // (null: JSON has no undefined)
      return void done?.(...m.args.map((a) => a ?? undefined));
    }
    if (m.event === 'show') return show(m.number, m.on);
    if (m.event === 'button') return views.get(m.panel)?.buttons[m.number - 1]?.tell();
    if (m.event === 'finished') return events.finished.tell(request(m.args[0], m.args[1]));
    if (m.event === 'theme') {
      api.panels.themeName = m.args[0];
      return void events.theme?.(m.args[0]);
    }
    events[m.event]?.tell(...m.args);
  };
  globalThis.__surfApi = api;
  give(api);
})();
