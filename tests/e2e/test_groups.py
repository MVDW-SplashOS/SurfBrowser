"""Tab groups: collapsed, edited, taken apart, closed and saved; the search
through the tabs; and the reload button's own menu."""

import time

from surf import SurfTest, until
from test_dragging import DraggingTest

PAGES = {f"/{n}": f"<title>Tab {n}</title><p>{n}" for n in range(1, 6)}


class Tabs(SurfTest):
    pages = PAGES

    def setUp(self):
        surf = self.surf
        surf.go(self.web.url("/1"))
        for n in (2, 3):
            surf.keys("Ctrl+t")
            surf.go(self.web.url(f"/{n}"))
        until("three tabs", lambda: surf.tabs() == ["Tab 1", "Tab 2", "Tab 3"])

    def tearDown(self):
        surf = self.surf
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/5"))
        self.on("Tab 5", "tab.close-others")
        until("one tab", lambda: surf.tabs() == ["Tab 5"])

    def menu(self, tab):
        surf = self.surf
        surf.point(surf.find(tab, "page tab"), 3)
        until(f"the menu of {tab}", lambda: surf.all(role="menu"))

    def on(self, tab, action):
        self.menu(tab)
        self.surf.keys("Esc")
        until("the menu to close", lambda: not self.surf.all(role="menu"))
        self.surf.do(action)

    def group(self, tab, name):
        surf = self.surf
        self.on(tab, "tab.group-new")
        surf.fields("Name this group")[0].write(name)
        surf.keys("Enter")
        return surf.find(name, "button")

    def chip(self, name, button=1):
        # (its margin above it is not in the place it says it has)
        self.surf.point(self.surf.find(name, "button"), button, dy=14)

    def order(self):
        return DraggingTest.order(self)

    def edit(self, chip):
        self.chip(chip, 3)
        self.surf.fields("Name this group")


class GroupsTest(Tabs):
    def test_collapse_and_expand(self):
        surf = self.surf
        self.group("Tab 2", "Work")
        # the tab in front is the group's: another comes in front
        surf.point(surf.find("Tab 2", "page tab"))
        self.chip("Work")
        until("its tab to go", lambda: surf.tabs() == ["Tab 1", "Tab 3"])
        self.chip("Work · 1")
        until("it again", lambda: self.order() == ["Tab 1", "Tab 2", "Tab 3"])

    def test_collapse_the_last(self):
        surf = self.surf
        self.group("Tab 3", "End")
        surf.point(surf.find("Tab 3", "page tab"))
        self.chip("End")
        until("the one before in front", lambda: surf.tabs() == ["Tab 1", "Tab 2"])
        # closing the others leaves the group alone with a new tab
        self.chip("End · 1")
        until("it again", lambda: len(surf.tabs()) == 3)

    def test_a_color_and_a_new_tab(self):
        surf = self.surf
        self.group("Tab 2", "Work")
        self.edit("Work")
        surf.click("Red", "toggle button")
        surf.click("New Tab in Group", "button")
        until("the new tab", lambda: len(surf.tabs()) == 4)
        surf.go(self.web.url("/4"))
        self.chip("Work")
        until("both to go", lambda: surf.tabs() == ["Tab 1", "Tab 3"])
        surf.find("Work · 2", "button")
        self.chip("Work · 2")
        until("both again", lambda: len(surf.tabs()) == 4)

    def test_ungroup(self):
        surf = self.surf
        self.group("Tab 2", "Work")
        self.edit("Work")
        surf.click("Ungroup", "button")
        surf.gone("Work", "button")
        self.assertEqual(len(surf.tabs()), 3)

    def test_close(self):
        surf = self.surf
        self.group("Tab 2", "Work")
        self.edit("Work")
        surf.click("Close Group", "button")
        until("its tab to go", lambda: surf.tabs() == ["Tab 1", "Tab 3"])



class SavedGroupsTest(Tabs):
    settings = {"startup": "last-tabs"}

    def test_they_come_back(self):
        surf = self.surf
        self.group("Tab 1", "Open")
        self.group("Tab 3", "Shut")
        self.chip("Shut")
        until("its tab to go", lambda: surf.tabs() == ["Tab 1", "Tab 2"])
        time.sleep(3)  # (the session is saved a moment later)
        surf.restart()
        surf.find("Open", "button")
        chip = surf.find("Shut · 1", "button")
        self.assertEqual(surf.tabs(), ["Tab 1", "Tab 2"])
        self.chip(chip.name)
        until("the third", lambda: len(surf.tabs()) == 3)


class TabSearchTest(Tabs):
    def search(self, words):
        self.surf.do("win.search-tabs")
        self.surf.dialog("Search Tabs")
        time.sleep(0.5)
        self.surf.type(words)

    def test_open_close_and_reopen(self):
        surf = self.surf
        self.search("/1")
        dialog = surf.dialog("Search Tabs")
        until("only that one", lambda: len(dialog.all("Close Tab", "button")) == 1)
        surf.keys("Down")
        surf.keys("Up")
        surf.keys("Enter")
        until("it in front", lambda: surf.window.name.startswith("Tab 1"))
        self.search("/3")
        dialog = surf.dialog("Search Tabs")
        until("only that one", lambda: len(dialog.all("Close Tab", "button")) == 1)
        dialog.all("Close Tab", "button")[0].click()
        until("it closed", lambda: surf.tabs() == ["Tab 1", "Tab 2"])
        surf.find("Recently Closed", "label")
        surf.keys("Enter")
        until("it open again", lambda: len(surf.tabs()) == 3)

    def test_nothing(self):
        surf = self.surf
        self.search("no such tab")
        surf.containing("No Tabs Found")
        surf.keys("Enter")
        surf.close("Search Tabs")


class ReloadButtonTest(Tabs):
    def test_its_menu(self):
        surf = self.surf
        page = surf.page(self.web.url("/3"))
        page.js("window.before = 1; 0")
        surf.point(surf.find("Reload", "button"), 3)
        until("its menu", lambda: surf.all(role="menu"))
        surf.keys("Esc")
        surf.do("win.empty-cache-reload")
        until("it loaded again", lambda: page.js("window.before === undefined"))
