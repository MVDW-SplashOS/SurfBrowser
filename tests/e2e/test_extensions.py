"""Extensions: loading, buttons, popups, menus, and what they ask of tabs."""

import json
import os
import time

from surf import SurfTest, own_cef, until

MANIFEST = {
    "manifest_version": 3,
    "name": "Tester",
    "version": "1.0",
    "description": "For the tests",
    "action": {"default_popup": "popup.html", "default_title": "Tester"},
    "background": {"service_worker": "background.js"},
    "content_scripts": [{"matches": ["http://localhost/*"], "js": ["content.js"]}],
    "permissions": [
        "tabs", "contextMenus", "storage", "sidePanel", "notifications", "tabGroups", "sessions", "search",
        "bookmarks", "desktopCapture",
    ],
    "optional_permissions": ["history"],
    "side_panel": {"default_path": "panel.html"},
    "options_page": "options.html",
    "omnibox": {"keyword": "tt"},
    "commands": {"hello": {"suggested_key": {"default": "Ctrl+Shift+U"}, "description": "Say hello"}},
}
BACKGROUND = """
chrome.contextMenus.create({id: 'menu', title: 'Tester && more', contexts: ['all']});
chrome.contextMenus.create({id: 'check', title: 'Tick', type: 'checkbox', contexts: ['all']});
chrome.contextMenus.onClicked.addListener(i => chrome.storage.local.set({clicked: i.menuItemId}));
chrome.commands.onCommand.addListener(c => chrome.storage.local.set({command: c}));
chrome.omnibox.onInputChanged.addListener((t, suggest) => suggest([{content: 'x ' + t, description: 'Suggested ' + t}]));
chrome.omnibox.onInputEntered.addListener(t => chrome.storage.local.set({entered: t}));
chrome.runtime.onMessage.addListener((m, s, answer) => {
  (async () => {
    if (m.do == 'tabs') answer((await chrome.tabs.query({})).map(t => t.url));
    if (m.do == 'create') answer((await chrome.tabs.create({url: m.url})).id);
    if (m.do == 'window') answer((await chrome.windows.create({url: m.url})).id);
    if (m.do == 'windows') answer((await chrome.windows.getAll({populate: true})).length);
    if (m.do == 'close') { const [t] = await chrome.tabs.query({url: m.url}); await chrome.tabs.remove(t.id); answer(1); }
    if (m.do == 'update') { const [t] = await chrome.tabs.query({url: m.url}); await chrome.tabs.update(t.id, {active: true, pinned: true}); answer(1); }
    if (m.do == 'badge') { await chrome.action.setBadgeText({text: '7'}); await chrome.action.setTitle({title: 'New title'}); answer(1); }
    if (m.do == 'stored') answer(await chrome.storage.local.get());
    if (m.do == 'run') {
      try { answer(await (RUN[m.name])()) } catch (e) { answer('error: ' + e.message) }
    }
  })();
  return true;
});
const tab = async url => (await chrome.tabs.query({})).find(t => t.url.split('?')[0].endsWith(url));
const RUN = {
  group: async () => {
    const a = await tab('/new'), b = await tab('/');
    const id = await chrome.tabs.group({tabIds: [a.id, b.id]});
    await chrome.tabGroups.update(id, {title: 'Ours', color: 'green', collapsed: false});
    await chrome.tabGroups.move(id, {index: -1});
    const [g] = await chrome.tabGroups.query({title: 'Ours'});
    await chrome.tabs.ungroup([a.id, b.id]);
    return g.color;
  },
  move: async () => { await chrome.tabs.move((await tab('/new')).id, {index: 0}); return (await tab('/new')).index },
  duplicate: async () => { const t = await chrome.tabs.duplicate((await tab('/new')).id); await chrome.tabs.remove(t.id); return 'ok' },
  sessions: async () => {
    const all = await chrome.sessions.getRecentlyClosed(); await chrome.sessions.restore(); return all.length > 0;
  },
  windows: async () => {
    const w = await chrome.windows.create({url: 'about:blank', width: 500, height: 400});
    await chrome.windows.update(w.id, {state: 'maximized'});
    await chrome.windows.update(w.id, {state: 'normal', focused: true});
    const t = await tab('/new'); await chrome.tabs.move(t.id, {windowId: w.id, index: -1});
    await chrome.windows.remove(w.id); return 'ok';
  },
  shut: async () => {
    const a = await tab('/new');
    const id = await chrome.tabs.group({tabIds: [a.id]});
    const shut = async () => { await chrome.tabGroups.update(id, {collapsed: true}); return (await chrome.tabGroups.get(id)).collapsed };
    const was = [await shut()];
    await chrome.tabs.update(a.id, {active: true});  // (each of these opens it)
    was.push(await shut()); await chrome.tabs.update(a.id, {pinned: true});
    await chrome.tabs.update(a.id, {pinned: false});
    const again = await chrome.tabs.group({tabIds: [a.id]});
    await chrome.tabGroups.update(again, {collapsed: true}); await chrome.tabs.move(a.id, {index: 0});
    return was.join();
  },
  apart: async () => {
    const a = await tab('/new'), w = await chrome.windows.create({url: 'about:blank'});
    const id = await chrome.tabs.group({tabIds: [a.id]});
    await chrome.tabGroups.update(id, {title: 'Moved', color: 'red'});
    await chrome.tabGroups.move(id, {windowId: w.id, index: -1});
    const [g] = await chrome.tabGroups.query({title: 'Moved'});
    const [t] = await chrome.tabs.query({groupId: g.id});
    await chrome.windows.remove(w.id); await new Promise(r => setTimeout(r, 2000));
    const [last] = await chrome.sessions.getRecentlyClosed({maxResults: 1});
    const back = await chrome.sessions.restore(last.window?.sessionId);
    await chrome.windows.remove(back.window.id);
    return [g.color, t.url.endsWith('/new'), last.window.tabs.length].join();
  },
  kinds: async () => {
    const t = await chrome.tabs.create({url: 'about:blank'});
    const p = await chrome.windows.create({tabId: t.id, type: 'popup'});
    const q = await chrome.windows.create({url: 'about:blank', type: 'popup', width: 300, height: 200});
    for (const state of ['minimized', 'normal', 'fullscreen', 'normal']) await chrome.windows.update(q.id, {state});
    await chrome.windows.update(q.id, {focused: false});
    const kinds = [p.type, q.type]; await chrome.windows.remove(p.id); await chrome.windows.remove(q.id);
    return kinds.join();
  },
  there: async () => {
    const t = await chrome.tabs.create({url: 'about:blank'}), w = await chrome.windows.create({url: 'about:blank'});
    const id = await chrome.tabs.group({tabIds: [t.id], createProperties: {windowId: w.id}});
    const g = await chrome.tabGroups.get(id); await chrome.windows.remove(w.id); return g.windowId === w.id;
  },
  after: async () => {
    const w = await chrome.windows.create({url: new URL('/slow', (await chrome.tabs.query({})).find(t => t.url.startsWith('http')).url).href});
    await new Promise(r => setTimeout(r, 500));
    chrome.windows.remove(w.id);  // (it is still closing when the tab comes)
    const t = await chrome.tabs.create({url: 'about:blank'}); await new Promise(r => setTimeout(r, 1500));
    const there = (await chrome.tabs.query({})).some(o => o.id === t.id);
    if (there) await chrome.tabs.remove(t.id); return there;
  },
  wrong: async () => {
    const no = async f => { try { await f(); return 'fine' } catch (e) { return 'refused' } };
    const t = await chrome.tabs.create({url: 'about:blank'});
    const said = [await no(() => chrome.tabs.group({tabIds: [t.id], groupId: 987654})),
      await no(() => chrome.tabGroups.update(987654, {title: 'x'})), await no(() => chrome.tabs.remove(987654))];
    await chrome.tabs.remove(t.id); return said.join();
  },
  pinned: async () => {
    const t = await chrome.tabs.create({url: 'about:blank', pinned: true}), w = await chrome.windows.create({url: 'about:blank'});
    await chrome.tabs.move(t.id, {windowId: w.id, index: -1});
    const now = await chrome.tabs.get(t.id); await chrome.windows.remove(w.id); return [now.windowId === w.id, now.pinned].join();
  },
  first: async () => { const t = await chrome.tabs.create({url: 'about:blank', index: 0, active: false}); await chrome.tabs.remove(t.id); return t.index },
  here: async () => {
    const t = await chrome.tabs.create({url: 'about:blank'});
    const before = (await chrome.windows.getAll()).map(w => w.id);
    await chrome.search.query({text: 'words', disposition: 'NEW_WINDOW'}); await new Promise(r => setTimeout(r, 1000));
    for (const w of await chrome.windows.getAll()) if (!before.includes(w.id)) await chrome.windows.remove(w.id);
    await chrome.search.query({text: 'words', tabId: t.id}); return 'ok';
  },
  bookmarks: async () => {
    const f = await chrome.bookmarks.create({title: 'Folder'});
    const b = await chrome.bookmarks.create({parentId: f.id, title: 'Theirs', url: 'https://theirs.example/'});
    await chrome.bookmarks.update(b.id, {title: 'Changed'});
    return (await chrome.bookmarks.search('Changed')).length;
  },
  search: async () => { await chrome.search.query({text: 'words', disposition: 'NEW_TAB'}); return 'ok' },
  panel: async () => { await chrome.sidePanel.setOptions({path: 'panel.html', enabled: true}); return 'ok' },
  popup: async () => { await chrome.action.openPopup(); return 'ok' },
  permission: async () => chrome.permissions.contains({permissions: ['history']}),
};
"""
FILES = {
    "manifest.json": json.dumps(MANIFEST),
    "background.js": BACKGROUND,
    "content.js": """document.documentElement.dataset.tester = 'here';
addEventListener('message', async e => { if (e.data.ask) postMessage({answer: await chrome.runtime.sendMessage(e.data.ask)}) });""",
    "popup.html": "<title>Popup</title><body style='width:200px;height:100px'>the popup",
    "panel.html": "<title>Panel</title>the panel",
    "options.html": "<title>Tester Options</title>options",
}
PAGES = {"/": "<title>Host</title><p>some text", "/new": "<title>New</title>", "/closed": "<title>Closed</title>",
         "/slow": "<title>Slow</title><script>onbeforeunload = () => { const t = Date.now(); while (Date.now() - t < 700); }</script>"}


@own_cef
class ExtensionsTest(SurfTest):
    pages = PAGES
    count = 0

    @classmethod
    def before(cls):
        cls.folder = cls.surf.path("tester")
        os.makedirs(cls.folder)
        for name, text in FILES.items():
            with open(os.path.join(cls.folder, name), "w") as f:
                f.write(text)

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        surf = cls.surf
        surf.do("win.extensions")
        surf.point(surf.find("Load from Folder…", "list item"))
        surf.choose_file(cls.folder)
        surf.find("Tester")
        surf.close("Extensions")

    def ask(self, page, **question):
        return page.js(
            "new Promise(done => { addEventListener('message', e => 'answer' in e.data && done(e.data.answer));"
            f" postMessage({{ask: {json.dumps(question)}}}) }})"
        )

    def host(self):
        type(self).count += 1  # (another test's tab may show the same page)
        page = self.surf.go(self.web.url(f"/?{self.count}"))
        until("the content script", lambda: page.js("document.documentElement.dataset.tester") == "here")
        return page

    def test_tabs_and_windows(self):
        surf, page = self.surf, self.host()
        self.assertIn(self.web.url(f"/?{self.count}"), self.ask(page, do="tabs"))
        self.ask(page, do="create", url=self.web.url("/new"))
        until("its tab", lambda: "New" in surf.tabs())
        self.ask(page, do="update", url=self.web.url("/new"))
        self.ask(page, do="close", url=self.web.url("/new"))
        until("no tab", lambda: "New" not in surf.tabs())
        self.assertEqual(self.ask(page, do="windows"), 1)

    def test_button_popup_and_badge(self):
        surf, page = self.surf, self.host()
        self.pin()
        surf.click(lambda n: n in ("Tester", "New title"), "button")
        until("the popup", lambda: any(t["url"].endswith("/popup.html") for t in surf.targets("other") + surf.targets()))
        surf.keys("Esc")
        until("it to close", lambda: not any(t["url"].endswith("/popup.html") for t in surf.targets()))
        self.ask(page, do="badge")
        surf.find(lambda n: "New title" in n)

    def pin(self):
        """Its button on the toolbar."""
        if not self.surf.all(lambda n: n in ("Tester", "New title"), "button"):
            self.surf.click("Extensions", "toggle button")
            self.surf.click("Pin to Toolbar")
            time.sleep(1)

    def test_apis(self):
        surf, page = self.surf, self.host()
        self.ask(page, do="create", url=self.web.url("/new"))
        surf.point(surf.all("Host", "page tab")[-1])
        self.ask(page, do="create", url=self.web.url("/closed"))
        until("it", lambda: "Closed" in surf.tabs())
        surf.keys("Ctrl+w")
        until("it gone", lambda: "Closed" not in surf.tabs())
        for name, wanted in (
            ("group", "green"), ("move", 0), ("duplicate", "ok"), ("shut", "true,true"), ("first", 0),
            ("sessions", True), ("windows", "ok"), ("kinds", "popup,popup"), ("there", True), ("here", "ok"), ("new", 1), ("apart", "red,true,1"),
            ("bookmarks", 1), ("search", "ok"), ("permission", False), ("panel", "ok"),
            ("after", True), ("wrong", "refused,refused,refused"), ("pinned", "true,false"),
        ):  # fmt: skip
            with self.subTest(name):
                if name == "new":  # (the one of before went with its window)
                    self.ask(page, do="create", url=self.web.url("/new"))
                    # (one that has not loaded yet is not kept when its window closes)
                    until("its page", lambda: "New" in surf.tabs())
                    continue
                self.assertEqual(self.ask(page, do="run", name=name), wanted)

    def test_button_menu_and_side_panel(self):
        surf = self.surf
        self.host()
        self.pin()
        for action in ("side-panel", "options"):
            surf.point(surf.find(lambda n: n in ("Tester", "New title"), "button"), 3, dy=12)
            time.sleep(0.5)
            surf.menu("ext." + action)
            time.sleep(1)
        until("its options", lambda: "Tester Options" in surf.tabs())
        self.host()
        for button in surf.all("Close Side Panel"):
            button.click()

    def test_context_menu(self):
        surf, page = self.surf, self.host()
        surf.press(page, "p", 3)
        holder = until("its item", lambda: [
            (w, a) for top in surf.windows() for w in top.tree() for a in w.actions() if a.startswith("ctx.ext-")])[0]  # fmt: skip
        surf.menu(holder[1])
        until("the click", lambda: self.ask(page, do="stored").get("clicked"))

    def test_shortcut_and_address_bar(self):
        surf, page = self.surf, self.host()
        surf.keys("Ctrl+Shift+u")
        until("the command", lambda: self.ask(page, do="stored").get("command") == "hello")
        surf.keys("Ctrl+l")
        surf.type("tt word")
        surf.containing("Suggested word")
        surf.keys("Enter")
        until("the word", lambda: self.ask(page, do="stored").get("entered"))

    def test_the_dialog(self):
        surf = self.surf
        surf.do("win.extensions")
        dialog = surf.dialog("Extensions")
        surf.point(until("its row", lambda: dialog.all(lambda n: n.startswith("Tester")))[0])
        surf.click("Permissions and Shortcuts") if surf.all("Permissions and Shortcuts") else None
        surf.close("Extensions") if surf.all("Extensions", "dialog") else None
