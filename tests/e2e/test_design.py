"""What every dialog and field does alike."""

import time

from surf import SurfTest, until

PAGES = {"/": "<title>Page</title>words", "/two": "<title>Two</title>two"}


class SameEverywhereTest(SurfTest):
    pages = PAGES

    def test_escape_closes_every_dialog(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        for action, title in (
            ("win.history", "History"),
            ("win.downloads", "Downloads"),
            ("win.bookmarks", "Bookmarks"),
            ("win.passwords", "Passwords"),
            ("win.forms", "Addresses and Cards"),
            ("win.extensions", "Extensions"),
            ("win.search-tabs", "Search Tabs"),
            ("win.task-manager", "Task Manager"),
            ("win.clear-data", "Clear Browsing Data"),
            ("win.settings", "Settings"),
            ("win.shortcuts", "Keyboard Shortcuts"),
        ):
            with self.subTest(title):
                surf.do(action)
                surf.find(title, "dialog")
                time.sleep(0.5)
                surf.keys("Esc")
                surf.gone(title, "dialog")

    def test_escape_in_the_address_bar(self):
        surf = self.surf
        url = self.web.url("/two")
        surf.go(url)
        surf.keys("Ctrl+l")
        surf.type("something else")
        time.sleep(1)
        surf.keys("Esc")
        surf.keys("Esc")
        time.sleep(1)
        self.assertFalse(surf.all(lambda n: "Search" in n, "label"), "the suggestions are open")
        # the page again, not a search
        surf.keys("Enter")
        time.sleep(1.5)
        self.assertEqual(surf.tabs(), ["Two"])

    def test_the_list_of_shortcuts(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+j")
        surf.find("Downloads", "dialog")
        surf.keys("Esc")
        surf.gone("Downloads", "dialog")
        surf.keys("Ctrl+Shift+question")
        surf.find("Keyboard Shortcuts", "dialog")
        for name in ("New Tab", "Find in Page", "Developer Tools"):
            surf.containing(name)
        surf.keys("Esc")
