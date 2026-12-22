"""The browser's own windows: history, bookmarks, find, settings, clearing."""

import json
import os
import time

from gi.repository import Atspi
from surf import SurfTest, own_cef, until

PAGES = {
    "/": "<title>First</title><p>surf and Surf and surf",
    "/two": "<title>Second</title><p>two",
    "/cookie": (200, {"set-cookie": "kept=yes; Max-Age=9999"}, "<title>Cookie</title>"),
}


class FindTest(SurfTest):
    pages = PAGES

    def test_find_in_page(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+f")
        surf.find("Find in Page", "text").write("surf")
        surf.containing("of 3")
        surf.keys("Ctrl+g")
        surf.containing("2 of 3")
        surf.keys("Shift+F3")
        surf.containing("1 of 3")
        surf.click("Next Match (Enter)")
        surf.click("Previous Match (Shift+Enter)")
        surf.find("Find in Page", "text").write("nowhere")
        surf.containing("No")
        surf.click("Close (Esc)")
        surf.gone("Find in Page", "text")


class HistoryTest(SurfTest):
    pages = PAGES

    def test_history(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.go(self.web.url("/two"))
        surf.keys("Ctrl+h")
        dialog = surf.dialog("History")
        until("both pages", lambda: dialog.all("First") and dialog.all("Second"))
        surf.type("sec")
        until("only one", lambda: dialog.all("Second") and not dialog.all("First"))
        for _ in "sec":
            surf.keys("BackSpace")
        until("both", lambda: dialog.all("First"))
        dialog.all("Remove from History")[0].click()
        until("one page less", lambda: len(dialog.all("Remove from History")) == 1)
        surf.close("History")
        surf.keys("Ctrl+Shift+Delete")
        surf.dialog("Clear Browsing Data")
        surf.click("Clear", "button")
        surf.gone("Clear Browsing Data", "dialog")
        surf.keys("Ctrl+h")
        surf.find("No History")
        surf.close("History")


class SuggestionsTest(SurfTest):
    pages = PAGES

    def test_pages_seen_before_are_suggested(self):
        surf = self.surf
        surf.go(self.web.url("/two"))
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+l")
        surf.type("second")
        surf.find("Second", "label")
        surf.keys("Down")  # (the search)
        surf.keys("Down")
        surf.keys("Enter")
        surf.page(self.web.url("/two"))


class SearchSuggestionsTest(SurfTest):
    """What the search engine suggests, and the address completed in place."""

    settings = {"search-engine": "brave", "search-suggestions": True}
    flags = "ignore-certificate-errors"
    pages = {**PAGES, "https://search.brave.com/api/suggest": ("application/json", '["red", ["red", "red fox", "red panda"]]'),
             "https://search.brave.com/search": "<title>Found</title>"}  # fmt: skip

    def test_they_come_and_the_arrows_go_through_them(self):
        surf = self.surf
        surf.keys("Ctrl+l")
        surf.type("red")
        surf.find("red panda", "label")
        # to the second, back to what was typed, and to the last from there
        for key in ("Down", "Down", "Up", "Up", "Up", "Enter"):
            surf.keys(key)
            time.sleep(0.2)
        until("the last", lambda: self.searched("panda"))
        surf.keys("Ctrl+l")
        surf.keys("Delete")
        surf.type("red")
        surf.point(surf.find("red fox", "label"), dy=8)
        until("the one clicked on", lambda: self.searched("fox"))

    def searched(self, word):
        return any("/search?" in p and word in p for _, p in self.web.requests)

    def test_an_address_is_completed(self):
        surf = self.surf
        surf.go(self.web.url("/two"))
        surf.keys("Ctrl+l")
        surf.keys("Delete")
        surf.type("localh")
        time.sleep(1)
        surf.keys("Enter")
        surf.page(self.web.url("/"))


class BookmarksTest(SurfTest):
    pages = PAGES

    def test_bookmarks(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        surf.find("Bookmark Added")
        surf.click("Done")
        surf.gone("Bookmark Added")
        surf.keys("Ctrl+Shift+b")
        file = os.path.join(surf.data, "bookmarks.json")
        until("the bookmark", lambda: "First" in open(file).read())
        surf.keys("Ctrl+Shift+o")
        dialog = surf.dialog("Bookmarks")
        until("it in the list", lambda: dialog.all(lambda n: "First" in n))
        surf.close("Bookmarks")


class CloseTest(SurfTest):
    def test_the_session_can_end_with_a_dialog_open(self):
        self.surf.keys("Ctrl+h")
        self.surf.dialog("History")
        self.assertEqual(self.surf.stop(), 0)


class SettingsTest(SurfTest):
    pages = PAGES

    def file(self):
        with open(self.surf.path("config/splashos/settings/com.splashos.Surf.json")) as f:
            return json.load(f)

    def test_the_dialog_writes_the_settings(self):
        surf = self.surf
        surf.keys("Ctrl+comma")
        dialog = surf.dialog("Settings")
        was = self.file().get("spell-check", True)
        dialog.all(lambda n: n == "Check Spelling" or "pelling" in n, "check box")[0].click()
        until("the setting", lambda: self.file().get("spell-check") == (not was))
        surf.close("Settings")

    def test_a_folder_a_choice_and_text(self):
        surf = self.surf
        surf.keys("Ctrl+comma")
        dialog = surf.dialog("Settings")
        folder = surf.path("Elsewhere")
        os.makedirs(folder)
        self.show(dialog, "Save Files To")
        surf.choose_file(folder)
        until("the folder", lambda: folder in self.file().values())
        self.show(dialog, "Search Engine")
        surf.keys("Down")
        surf.keys("Enter")
        until("another engine", lambda: self.file().get("search-engine", "duckduckgo") != "duckduckgo")
        surf.close("Settings")

    def show(self, dialog, name):
        """Turns the wheel until the row is in view, and clicks on it."""
        surf = self.surf
        surf.point(dialog)
        row = until(name, lambda: dialog.all(name, "label", showing=False))[0]
        bottom = surf.input.geometry(surf.input.windows()[-1])[3]
        for _ in range(60):
            if 120 < row.spot()[1] < bottom - 120:
                break
            wheel = 5 if row.spot()[1] > 120 else 4
            surf.input.button(wheel, 1)
            surf.input.button(wheel, 0)
            time.sleep(0.05)
        surf.point(row, dy=8)

    def test_own_filters_are_kept(self):
        surf = self.surf
        surf.keys("Ctrl+comma")
        dialog = surf.dialog("Settings")
        text = next(w for w in dialog.all(showing=False) if w.has(Atspi.StateType.MULTI_LINE))
        for rule in ("###one", "###two"):
            text.write(rule)
        until("them", lambda: "###two" in self.file().values())
        surf.close("Settings")

    def test_pages_follow_the_file(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        size = lambda: page.js("getComputedStyle(document.body).fontSize")  # noqa: E731
        self.assertEqual(size(), "16px")
        surf.set(font_size="20")
        until("the larger text", lambda: size() == "20px")

    def test_a_search_goes_to_the_engine(self):
        self.web.pages["/search"] = lambda r: f"<title>Found {r.path}</title>"
        self.surf.set(search_engine="custom", search_url=self.web.url("/search?q=%s"))
        self.surf.enter("two words")
        page = self.surf.page(self.web.url("/search"))
        self.assertIn("two", page.js("location.search"))


@own_cef
class ClearDataTest(SurfTest):
    pages = PAGES

    def test_cookies_go(self):
        surf = self.surf
        page = surf.go(self.web.url("/cookie"))
        self.assertIn("kept", page.js("document.cookie"))
        surf.do("win.clear-data")
        dialog = surf.dialog("Clear Browsing Data")
        for name in ("Cookies and Site Data", "Cached Images and Files", "List of Downloads"):
            until(name, lambda: dialog.all(name, "check box"))
            box = dialog.all(name, "check box")[0]
            if not box.checked:
                box.click()
        surf.click("Clear", "button")
        until("no cookies", lambda: "kept" not in page.js("document.cookie"), 30)


@own_cef
class TaskManagerTest(SurfTest):
    pages = PAGES

    def test_it_lists_and_ends_processes(self):
        surf = self.surf
        surf.go(self.web.url("/two"))
        surf.keys("Shift+Escape")
        dialog = surf.dialog("Task Manager")
        until("the page", lambda: dialog.all(lambda n: "Second" in n))
        surf.close("Task Manager")


class TabSearchTest(SurfTest):
    pages = PAGES

    def test_it_finds_an_open_tab(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/two"))
        surf.keys("Ctrl+Shift+a")
        surf.find("Search Tabs")
        surf.type("first")
        surf.keys("Enter")
        until("the first tab", lambda: surf.window.name.startswith("First"))
