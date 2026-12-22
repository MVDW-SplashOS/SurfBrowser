"""The Chrome Web Store, updates, and extensions without a popup."""

import json
import os
import threading
import time

from gi.repository import GLib
from surf import SurfTest, crx, own_cef, until

STORE = "https://chromewebstore.google.com/"
SERVER = "https://clients2.google.com/service/update2/crx"
INSTALL = "chrome.webstorePrivate.beginInstallWithManifest3({id: '%s', localizedName: '%s', iconUrl: ''})"
WORKER = """
chrome.sidePanel?.setPanelBehavior({openPanelOnActionClick: true});
chrome.action.onClicked.addListener(t => chrome.tabs.create({url: 'did.html'}));
const icon = async () => {
  const c = new OffscreenCanvas(16, 16).getContext('2d'); c.fillStyle = 'red'; c.fillRect(0, 0, 16, 16);
  await chrome.action.setIcon({imageData: c.getImageData(0, 0, 16, 16)});
  await chrome.action.setBadgeText({text: 'on'}); await chrome.action.setBadgeBackgroundColor({color: '#00aa00'});
  return 'done';
};
"""


def files(name, version="1.0", **more):
    manifest = {"manifest_version": 3, "name": name, "version": version, **more}
    return {
        "manifest.json": json.dumps(manifest), "worker.js": WORKER, "did.html": "<title>Did It</title>",
        "tab.html": "<title>Theirs</title>", "options.html": "<title>Its Options</title>", "panel.html": "a panel",
    }  # fmt: skip


BACKGROUND = {"service_worker": "worker.js"}


class Store(SurfTest):
    """A store with some packages in it."""

    flags = "ignore-certificate-errors"
    packages, slow = {}, threading.Event()

    @classmethod
    def before(cls):
        def serve(request):
            asked = request.path
            cls.slow.wait(20)
            found = [p for i, p in cls.packages.items() if i in asked]
            if "response=redirect" not in asked:
                version = '<updatecheck codebase="https://clients2.google.com/new.crx" version="2.0" status="ok"/>'
                return ("text/xml", version)
            return ("application/x-chrome-extension", found[0]) if found else (404, {}, "none")

        cls.slow.set()
        cls.web.pages.update({STORE: "<title>Store</title>", "/": "<title>Host</title>", SERVER: serve})

    @classmethod
    def package(cls, contents):
        id, package = crx(contents)
        cls.packages = {**cls.packages, id: package}
        return id

    def add(self, id, name=""):
        """The store's button; what tells its answer."""
        return self.ask(self.surf.go(STORE), INSTALL % (id, name))

    def ask(self, page, call):
        # (the page asks when a button is clicked)
        page.js(f"document.documentElement.click(); window.said = ''; {call}.then(() => said = 'yes', e => said = e.message); 1")
        return lambda: until("the answer", lambda: page.js("said"))


@own_cef
class StoreTest(Store):
    def test_1_its_buttons(self):
        surf = self.surf
        id = self.package(files("Grand", permissions=["tabs", "history"], host_permissions=["<all_urls>"]))
        said = self.add(id, "Grand")
        surf.answer("It can:", "Cancel")
        self.assertIn("cancelled", said())
        said = self.add(id, "Grand")
        page = surf.page(STORE)
        surf.answer("It can:", "Add Extension")
        self.assertEqual(said(), "yes")
        remove = f"chrome.management.uninstall('{id}')"
        said = self.ask(page, remove)
        surf.answer("Its settings and data", "Cancel")
        self.assertIn("cancelled", said())
        said = self.ask(page, remove)
        surf.answer("Its settings and data", "Remove")
        self.assertEqual(said(), "yes")

    def test_2_a_download_that_is_cancelled(self):
        id = self.package(files("Slow"))
        type(self).slow.clear()
        self.add(id)
        self.surf.answer("Downloading it", "Cancel")
        type(self).slow.set()
        time.sleep(1)
        self.assertFalse(self.surf.all(lambda n: "Slow" in n))

    def test_3_what_cannot_be_added(self):
        surf = self.surf
        broken = "c" * 32
        type(self).packages = {**self.packages, broken: b"nonsense"}
        for id in ("b" * 32, broken, "nothing"):
            with self.subTest(id):
                said = self.add(id)
                surf.containing("Could not add the extension")
                surf.click("Close", "button")
                self.assertIn("cancelled", said())

    def test_4_folders(self):
        surf = self.surf
        for name, manifest, wanted in (
            ("none", None, "Could not load the extension"),
            ("bad", {"content_scripts": [{"matches": ["nonsense"], "js": ["worker.js"]}]}, "could not start"),
        ):
            with self.subTest(name):
                folder = surf.path(name)
                os.makedirs(folder)
                for file, text in files(name, **(manifest or {})).items() if manifest else ():
                    with open(os.path.join(folder, file), "w") as f:
                        f.write(text)
                if not surf.all("Extensions", "dialog"):
                    surf.do("win.extensions")
                surf.point(surf.find("Load from Folder…", "list item"))
                surf.choose_file(folder)
                surf.containing(wanted)
                surf.click("Close", "button")
                surf.gone(wanted)

    def test_5_the_stores_page(self):
        surf = self.surf
        self.web.pages[STORE + "category/extensions"] = "<title>All of Them</title>"
        if not surf.all("Extensions", "dialog"):
            surf.do("win.extensions")
        surf.point(surf.find("Chrome Web Store", "list item"))
        until("the store", lambda: "All of Them" in surf.tabs())


@own_cef
class NoPopupTest(Store):
    """Buttons that do what the extension says, new tabs, shortcuts, its switches."""

    env = {"SURF_TEST_MESSAGES": "1"}
    NAME = "Worker"

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.id = cls.package(files(
            cls.NAME, action={}, background=BACKGROUND, permissions=["sidePanel", "contextMenus"],
            side_panel={"default_path": "panel.html"}, options_page="options.html",
            chrome_url_overrides={"newtab": "tab.html"},
            commands={"_execute_action": {"suggested_key": {"default": "Alt+Shift+K"}},
                      "other": {"suggested_key": {"default": "Alt+Shift+L"}, "description": "Another"}},
        ))  # fmt: skip
        test = cls("test_1_the_button")
        test.add(cls.id)
        cls.surf.answer("Replace the page", "Add Extension")
        cls.surf.find("Extensions", "toggle button")

    def tell(self, **message):
        self.surf.app_do("test-message", GLib.Variant("s", json.dumps({"request": 99, **message})))
        time.sleep(0.3)

    def panel(self):
        return bool(self.surf.all("Close Side Panel"))

    def test_1_the_button(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.click("Extensions", "toggle button")
        surf.click(self.NAME, "button")
        until("its panel", self.panel)
        surf.click("Extensions", "toggle button")
        surf.click("Pin to Toolbar")
        time.sleep(1)
        surf.click(self.NAME, "button")
        until("it closed", lambda: not self.panel())
        surf.keys("Alt+Shift+k")
        until("its panel, by key", self.panel)
        surf.click("Close Side Panel")
        # only a click is told
        worker = until("its worker", lambda: [t for t in surf.targets("service_worker") if self.id in t["url"]])[0]
        from surf import Page

        inside = Page(worker)
        inside.js("self.chrome.sidePanel.setPanelBehavior({openPanelOnActionClick: false})")
        surf.click(self.NAME, "button")
        until("what it does", lambda: "Did It" in surf.tabs())
        surf.keys("Alt+Shift+k")
        until("that again", lambda: surf.tabs().count("Did It") == 2)
        surf.keys("Alt+Shift+l")
        # its icon and badge
        self.assertEqual(inside.js("icon()"), "done")
        surf.find(" on ", "label")
        surf.click("Extensions", "toggle button")
        surf.find("Unpin")
        surf.keys("Esc")
        inside.js("chrome.action.setPopup({popup: 'did.html'})")
        surf.keys("Alt+Shift+k")
        time.sleep(1)
        surf.keys("Esc")
        inside.js("chrome.action.setPopup({popup: ''})")

    def test_2_new_tabs(self):
        self.surf.do("win.new-tab")
        until("its page", lambda: "Theirs" in self.surf.tabs())
        self.surf.keys("Ctrl+w")

    def test_3_its_menu(self):
        surf = self.surf
        surf.point(surf.find(self.NAME, "button"), 3, dy=12)
        surf.menu("ext.manage")
        surf.close("Extensions")
        surf.point(surf.find(self.NAME, "button"), 3, dy=12)
        surf.menu("ext.unpin")
        surf.gone(self.NAME, "button")
        surf.click("Extensions", "toggle button")
        surf.click("Manage Extensions", "button")
        surf.close("Extensions")

    def test_4_what_it_may_do(self):
        surf = self.surf
        surf.do("win.extensions")
        surf.click("Permissions and Shortcuts")
        for name in ("Run in private windows", "Run in private windows"):
            surf.point(surf.containing(name, "list item") if surf.all(lambda n: name in n, "list item") else surf.find(name))
        surf.point(surf.find("Another", "list item"))
        surf.keys("x")  # (needs Ctrl or Alt)
        surf.keys("Alt+Shift+m")
        surf.gone("Press the new keys")
        surf.containing("Alt+Shift+M")
        surf.point(surf.find("Another", "list item"))
        surf.keys("BackSpace")
        time.sleep(0.5)
        surf.keys("Esc")
        surf.keys("Esc")

    def test_5_messages(self):
        """What extensions ask for that is not there (any more)."""
        surf = self.surf
        self.tell(type="permission_request", name="Asker", warnings=["  Read your history", "Do more"])
        surf.answer("Read your history", "Deny")
        self.tell(type="permission_request", name="Asker", warnings=["Do more"])
        surf.answer("Do more", "Allow")
        for message in (
            {"type": "duplicate_tab", "browser": 999},
            {"type": "update_group", "window": "none"},
            {"type": "move_group", "window": "none", "to": "none"},
            {"type": "move_tabs", "window": "none"},
            {"type": "group_tabs", "window": "none"},
            {"type": "restore_session", "id": "none"},
            {"type": "open_popup", "window": "none"},
            {"type": "side_panel", "window": "none"},
            {"type": "create_window", "tab": 999},
            {"type": "create_window", "private": True},
            {"type": "create_tab", "window": "none", "url": "about:blank"},
            {"type": "something_new"},
            {"type": "search", "text": "words", "where": "window"},
        ):
            with self.subTest(message["type"]):
                self.tell(**message)
        until("the search's window", lambda: len([w for w in surf.windows() if "win.new-tab" in w.actions()]) == 3)

    def test_6_off_and_on(self):
        surf = self.surf
        surf.do("win.extensions")
        switch = lambda: surf.find("Extensions", "dialog").all(role="check box")[0].act("toggle")  # noqa: E731
        switch()
        time.sleep(1)
        surf.close("Extensions")
        surf.gone("Extensions", "toggle button")
        surf.do("win.extensions")
        switch()
        time.sleep(1)
        surf.click("Remove", "button")
        surf.containing("Its settings and data")
        surf.all("Remove", "button")[-1].click()  # (the question's, not the row's)
        surf.gone(self.NAME)


@own_cef
class UpdatesTest(Store):
    env = {"SURF_NO_EXTENSION_UPDATES": None}

    def test_a_newer_version(self):
        surf = self.surf
        id = self.package(files("Aging"))
        self.add(id)
        surf.answer("no special permissions", "Add Extension")
        until("the first look", lambda: os.path.exists(os.path.join(surf.data, "extensions/checked")))


class StockCefTest(Store):
    """Chromium's own CEF starts extensions only with the browser."""

    env = {"SURF_TEST_STOCK_CEF": "1"}

    def test_with_a_restart(self):
        surf = self.surf
        folder = surf.path("plain")
        os.makedirs(folder)
        for file, text in files("Plain", action={}, options_page="options.html").items():
            with open(os.path.join(folder, file), "w") as f:
                f.write(text)
        surf.do("win.extensions")
        surf.point(surf.find("Load from Folder…", "list item"))
        surf.choose_file(folder)
        surf.click("Restart", "button")
        until("a new start", lambda: surf.window and surf.all("Extensions", "toggle button"), 60)
        time.sleep(1)
        surf.click("Extensions", "toggle button")
        time.sleep(1)
        surf.click("Plain", "button")
        surf.containing("Has No Menu Here")
        surf.click("Options", "button")
        until("its options", lambda: "Its Options" in surf.tabs())
