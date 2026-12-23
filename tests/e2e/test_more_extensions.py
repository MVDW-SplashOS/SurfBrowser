"""Extensions with their own icons, links in their popups, newer versions,
and private windows."""

import json
import os
import struct
import time
import zlib

from surf import Page, crx, own_cef, until
from test_store import BACKGROUND, Store, files


def picture(size=16, color=b"\x20\x60\xd0"):
    """A PNG of one color."""

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = (b"\0" + color * size) * size
    head = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


@own_cef
class IconsTest(Store):
    NAME = "Painter"

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.id = cls.package({
            **files(
                cls.NAME, icons={"16": "icon.png"}, background=BACKGROUND, options_page="options.html",
                action={"default_icon": "/icon.png", "default_popup": "popup.html"}, permissions=["tabs"],
                commands={"_execute_action": {"suggested_key": {"default": "Alt+Shift+J"}}},
            ),
            "icon.png": picture(),
            "popup.html": "<title>Popup</title><a id=tab href=did.html target=_blank>tab</a>"
                          "<button id=open>window</button><script src=popup.js></script>",
            "popup.js": "document.querySelector('#open').onclick = () => window.open('tab.html');",
        })  # fmt: skip
        test = cls("test_1_popup")
        test.add(cls.id)
        cls.surf.answer(f"Add “{cls.NAME}”?", "Add Extension")
        cls.surf.find("Extensions", "toggle button")

    def inside(self):
        found = until("its worker", lambda: [t for t in self.surf.targets("service_worker") if self.id in t["url"]])
        return Page(found[0])

    def popup(self):
        found = lambda: [t for t in self.surf.targets("other") + self.surf.targets() if t["url"].endswith("/popup.html")]  # noqa: E731
        return Page(until("the popup", found)[0])

    def test_1_popup(self):
        """chrome.action.openPopup, and links in the popup."""
        surf = self.surf
        surf.go(self.web.url("/"))
        for element, title in (("tab", "Did It"), ("open", "Theirs")):
            with self.subTest(element):
                self.inside().js("chrome.action.openPopup()")
                popup = self.popup()
                until("the popup's links", lambda popup=popup: popup.js("document.readyState == 'complete' && !!document.querySelector('#open')"))
                popup.js(f"document.querySelector('#{element}').click()", gesture=True)
                until("its tab", lambda title=title: title in surf.tabs())
                surf.keys("Esc")
                time.sleep(0.5)

    def test_2_its_icon(self):
        """The manifest's until the extension sets one."""
        surf = self.surf
        surf.click("Extensions", "toggle button")
        surf.click("Pin to Toolbar")
        time.sleep(0.5)
        surf.find(self.NAME, "button")
        inside = self.inside()
        inside.js("chrome.action.setBadgeText({text: 'on'})")
        surf.find(" on ", "label")
        self.assertEqual(inside.js("icon()"), "done")
        surf.click("Extensions", "toggle button")
        surf.find("Unpin")
        surf.keys("Esc")

    def test_3_a_shortcut_without_a_name(self):
        surf = self.surf
        surf.do("win.extensions")
        surf.click("Permissions and Shortcuts")
        row = surf.find("Use the extension", "list item")
        surf.point(row)
        surf.containing("Press the new keys")
        surf.keys("Tab")  # (no key for a shortcut)
        surf.containing("Press the new keys")
        surf.keys("Esc")
        until("the question to go", lambda: not surf.all(lambda n: "Press the new keys" in n))
        surf.keys("Esc")
        time.sleep(0.5)
        surf.close("Extensions")

    def test_4_only_a_private_window(self):
        """Its tabs do not open there: they get a window of their own."""

        def close_normal():
            normal = [w for w in surf.windows() if not w.all("Private Window")]
            self.assertEqual(len(normal), 1)
            normal[0].act("win.close-window")
            until("only the private one", lambda: len(surf.windows()) == 1)

        surf = self.surf
        surf.do("win.extensions")
        surf.click("Permissions and Shortcuts")
        name = "Run in private windows"
        surf.point(surf.containing(name, "list item") if surf.all(lambda n: name in n, "list item") else surf.find(name))
        time.sleep(1)
        surf.keys("Esc")
        time.sleep(0.5)
        surf.close("Extensions")
        surf.keys("Ctrl+Shift+n")
        until("the private window", lambda: len(surf.windows()) == 2)
        time.sleep(1)
        # its options, from the private window: in the normal one
        button = lambda: surf.window.all(self.NAME, "button")  # noqa: E731
        options = lambda: (surf.point(until("its button", button)[0], 3, dy=12), surf.menu("ext.options"))  # noqa: E731
        options()
        until("its options", lambda: surf.all("Its Options", "page tab"))
        self.assertEqual(len(surf.windows()), 2)
        close_normal()
        options()
        until("a window for them", lambda: len(surf.windows()) == 2)
        until("its options again", lambda: surf.all("Its Options", "page tab"))
        close_normal()
        # (it started anew when it was allowed)
        self.inside().js("chrome.tabs.create({url: 'did.html'})")
        until("a window for its tab", lambda: len(surf.windows()) == 2)


@own_cef
class NewerTest(Store):
    """The newer version is fetched while Surf runs, and used from the next
    start (or when the extension starts again)."""

    env = {"SURF_NO_EXTENSION_UPDATES": None}

    def listed(self):
        surf = self.surf
        surf.do("win.extensions")
        surf.find("Aging")
        found = [n.name + " " + n.text for n in surf.find("Extensions", "dialog").all() if n.name in ("1.0", "2.0")]
        return found

    def test_a_newer_version(self):
        surf = self.surf
        id, first = crx(files("Aging"), key="aging")
        same, second = crx(files("Aging", "2.0"), key="aging")
        self.assertEqual(id, same)
        type(self).packages = {id: first}
        self.add(id)
        surf.answer("no special permissions", "Add Extension")
        surf.find("Extensions", "toggle button")
        self.assertTrue(self.listed()[0].startswith("1.0"))
        surf.close("Extensions")
        type(self).packages = {id: second}
        checked = os.path.join(surf.data, "extensions/checked")
        if os.path.exists(checked):
            os.remove(checked)
        surf.restart()
        update = os.path.join(surf.data, "extensions", id, "update/manifest.json")
        until("the newer version", lambda: os.path.exists(update))
        self.assertEqual(json.load(open(update))["version"], "2.0")
        until("it told", lambda: "extensions updated" in surf.output())
        self.assertTrue(self.listed()[0].startswith("1.0"))
        switch = lambda: surf.find("Extensions", "dialog").all(role="check box")[0].act("toggle")  # noqa: E731
        switch()
        time.sleep(1)
        switch()
        until("the newer version to run", lambda: [n for n in surf.find("Extensions", "dialog").all() if n.name == "2.0"])
        self.assertFalse(os.path.exists(update))
        surf.close("Extensions")
        # looked at today already
        surf.restart()
        surf.find("Extensions", "toggle button")
