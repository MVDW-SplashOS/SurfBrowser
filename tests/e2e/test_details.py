"""Smaller things around a page: the lock's popover, bookmarks whose icon
comes late or whose folder is empty, a tab that leaves its group."""

import json
import os
import time

from surf import SurfTest, until
from test_groups import Tabs
from test_menus import PIXEL


class LockTest(SurfTest):
    """The icon in the address bar says how safe the connection is."""

    pages = {
        "https://secure.example/": "<title>Safe</title>",
        "http://plain.example/": "<title>Plain</title>",
    }

    flags = "ignore-certificate-errors"

    def press(self):
        address = self.surf.address
        address.act("activate-primary-icon")

    def test_what_it_says(self):
        surf = self.surf
        for url, title, says in (
            ("https://secure.example/", "Safe", "Connection Is Secure"),
            ("http://plain.example/", "Plain", "Connection Is Not Secure"),
        ):
            with self.subTest(url):
                surf.go(url)
                until("the page", lambda title=title: surf.tabs() == [title])
                self.press()
                surf.find(says)
                surf.keys("Esc")
                surf.gone(says)
        surf.go("about:blank")
        time.sleep(0.5)
        self.press()
        time.sleep(0.5)
        self.assertFalse(surf.all(lambda n: n.startswith("Connection Is")))


class BarTest(SurfTest):
    pages = {
        "/": "<title>First</title><link rel=icon href=/icon.png>",
        "/icon.png": ("image/png", PIXEL),
    }

    @classmethod
    def before(cls):
        os.makedirs(cls.surf.data)
        # (a folder that only a bookmark names: a file somebody wrote)
        marks = [{"title": "First", "url": cls.web.url("/"), "folder": ""}, {"title": "In", "url": "https://in.example/", "folder": "Named"}]
        with open(os.path.join(cls.surf.data, "bookmarks.json"), "w") as f:
            json.dump({"bookmarks": marks, "folders": ["Nothing"], "show-bar": True}, f)

    def test_1_folders(self):
        surf = self.surf
        for name in ("Nothing", "Named"):
            button = surf.find(name, "toggle button") if surf.all(name, "toggle button") else surf.find(name, "button")
            surf.point(button)
            time.sleep(0.6)
            self.assertIsNone(surf.process.poll())
            surf.keys("Esc")
            time.sleep(0.4)

    def test_2_its_icon_arrives(self):
        """The button stays, only its picture changes."""
        surf = self.surf
        surf.go(self.web.url("/"))
        until("the icon", lambda: any(path == "/icon.png" for _, path in self.web.requests))
        time.sleep(1)
        surf.find("First", "button")

    def test_3_in_a_private_window(self):
        """No "Open in Private Window" there."""
        surf = self.surf
        actions = lambda: {a for w in surf.window.tree() for a in w.actions()}  # noqa: E731
        private = lambda: [a for a in actions() if a == "bm.private"]  # noqa: E731
        surf.point(surf.find("First", "button"), 3)
        until("the menu", private)
        surf.keys("Esc")
        time.sleep(0.4)
        surf.keys("Ctrl+Shift+n")
        until("its window", lambda: len(surf.windows()) == 2)
        time.sleep(0.7)
        surf.point(until("the bookmark", lambda: surf.window.all("First", "button"))[0], 3)
        until("the menu", lambda: any(a == "bm.tab" for a in actions()))
        self.assertFalse(private())
        surf.keys("Esc")


class CannotSaveTest(SurfTest):
    """A bookmarks file that cannot be written is told in the log."""

    pages = {"/": "<title>First</title>"}

    @classmethod
    def before(cls):
        os.makedirs(os.path.join(cls.surf.data, "bookmarks.json/x"))

    def test_it_goes_on(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        until("the warning", lambda: "cannot save bookmarks" in surf.output())
        surf.keys("Esc")
        self.assertIsNone(surf.process.poll())


class LeavingAGroupTest(Tabs):
    def test_the_first_goes_behind_the_others(self):
        surf = self.surf
        self.group("Tab 1", "Work")
        # Tab 2 joins it
        self.menu("Tab 2")
        joins = {a for w in surf.window.tree() for a in w.actions() if a.startswith("tab.group")}
        surf.keys("Esc")
        self.assertIn("tab.group-new", joins)
        self.on("Tab 1", "tab.new-right")
        until("a tab beside it", lambda: len(surf.tabs()) == 4)
        # (one opened from a group's tab is in the group)
        self.on("Tab 1", "tab.group-remove")
        until("it to go behind", lambda: surf.tabs()[0] != "Tab 1")
