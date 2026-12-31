"""Tab groups: collapsed, edited, taken apart, closed and saved; the search
through the tabs; and the reload button's own menu."""

import time

from surf import SurfTest, until
from test_dragging import DraggingTest

PAGES = {f"/{n}": f"<title>Tab {n}</title><p>{n}<a id=new target=_blank href=/4>new" for n in range(1, 6)}
PAGES["/slow"] = lambda request: time.sleep(8) or "<title>Slow</title>"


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


class GroupMenusTest(Tabs):
    def test_with_other_tabs(self):
        """A link's tab joins the group of its page; other tabs join through
        their menu, and leave it."""
        surf = self.surf
        self.group("Tab 3", "Work")
        surf.press(surf.page(self.web.url("/3")), "#new")
        until("the new tab", lambda: "Tab 4" in surf.tabs())
        self.menu("Tab 1")
        # New Tab to the Right, Add Tab to New Group, Add Tab to Group
        for key in ("Down", "Down", "Enter", "Down", "Enter"):
            surf.keys(key)
            time.sleep(0.4)  # (the submenu slides in)
        time.sleep(1)
        self.chip("Work")
        surf.find("Work · 3", "button")
        until("only the other", lambda: self.surf.tabs() == ["Tab 2"])
        self.chip("Work · 3")
        until("all again", lambda: len(surf.tabs()) == 4)

    def test_a_menu_closed_in_its_submenu(self):
        """It left the focus there: no key did anything any more."""
        surf = self.surf
        self.group("Tab 3", "Work")
        for _ in range(2):
            self.menu("Tab 1")
            for key in ("Down", "Down", "Enter", "Esc"):
                surf.keys(key)
                time.sleep(0.4)
            until("it closed", lambda: not surf.all(role="menu"))
            time.sleep(0.5)
        surf.keys("Ctrl+t")
        until("a new tab", lambda: len(surf.tabs()) == 4)

    def test_all_tabs_in_it(self):
        """Shut, it leaves the window a new tab."""
        surf = self.surf
        self.on("Tab 1", "tab.close-others")
        until("one tab", lambda: surf.tabs() == ["Tab 1"])
        self.group("Tab 1", "All")
        self.chip("All")
        until("a new tab only", lambda: len(surf.tabs()) == 1 and surf.tabs() != ["Tab 1"])
        self.chip("All · 1")
        until("both", lambda: "Tab 1" in surf.tabs())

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
        surf.containing("No Results Found")
        surf.keys("Enter")
        surf.close("Search Tabs")


class ReloadButtonTest(Tabs):
    def test_its_menu(self):
        surf = self.surf
        page = surf.page(self.web.url("/3"))
        page.js("window.before = 1; 0")
        surf.point(surf.find("Reload", "button"), 3, dy=12)
        until("its menu", lambda: surf.all(role="menu"))
        surf.keys("Up")  # (the last one: Empty Cache and Hard Reload)
        surf.keys("Enter")
        until("it loaded again", lambda: page.js("window.before === undefined"))

    def test_stop(self):
        surf = self.surf
        surf.enter(self.web.url("/slow"))
        surf.click("Stop", "button")
        surf.find("Reload", "button")
        surf.click("Reload", "button")
