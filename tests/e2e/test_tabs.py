"""Tab groups, pins, the tabs' menu, and private windows."""

from surf import SurfTest, until

PAGES = {f"/{n}": f"<title>Tab {n}</title><a id=l href=/{n % 4 + 1}>next" for n in range(1, 5)}


class TabMenuTest(SurfTest):
    pages = PAGES

    def setUp(self):
        surf = self.surf
        while len(surf.tabs()) > 1:
            surf.keys("Ctrl+w")
            until("a tab less", lambda n=len(surf.tabs()): len(surf.tabs()) < n)
        surf.go(self.web.url("/1"))
        for n in (2, 3):
            surf.keys("Ctrl+t")
            surf.go(self.web.url(f"/{n}"))
        until("three tabs", lambda: surf.tabs() == ["Tab 1", "Tab 2", "Tab 3"])

    def menu(self, tab, action):
        surf = self.surf
        surf.point(surf.find(tab, "page tab"), 3)
        until(f"the menu of {tab}", lambda: surf.all(role="menu"))
        surf.keys("Esc")
        until("the menu to close", lambda: not surf.all(role="menu"))
        surf.do(action)

    def test_duplicate_new_and_close(self):
        surf = self.surf
        self.menu("Tab 2", "tab.duplicate")
        until("the copy", lambda: sorted(surf.tabs()) == ["Tab 1", "Tab 2", "Tab 2", "Tab 3"])
        self.menu("Tab 1", "tab.new-right")
        until("the new tab", lambda: len(surf.tabs()) == 5)
        self.menu("Tab 3", "tab.reload")
        self.menu("Tab 1", "tab.close-right")
        until("one tab", lambda: surf.tabs() == ["Tab 1"])

    def test_close_others(self):
        self.menu("Tab 2", "tab.close-others")
        until("one tab", lambda: self.surf.tabs() == ["Tab 2"])
        self.menu("Tab 2", "win.reopen-tab")
        until("one again", lambda: len(self.surf.tabs()) == 2)

    def test_pin(self):
        surf = self.surf
        self.menu("Tab 3", "tab.pin")
        # (a pinned tab has no Close button)
        until("it pinned", lambda: len(surf.window.all("Close Tab")) == 2)
        surf.do("tab.pin")
        until("it as before", lambda: len(surf.window.all("Close Tab")) == 3)
        self.menu("Tab 3", "tab.close")
        until("two tabs", lambda: len(surf.tabs()) == 2)

    def test_groups(self):
        surf = self.surf
        self.menu("Tab 2", "tab.group-new")
        surf.fields("Name this group")[0].write("Work")
        surf.keys("Enter")
        chip = surf.containing("Work")
        surf.point(chip)
        surf.point(surf.containing("Work"))
        self.menu("Tab 2", "tab.group-remove")
        until("no group", lambda: not surf.all("Work"))


class PrivateTest(SurfTest):
    pages = PAGES

    def test_a_private_window_keeps_nothing(self):
        surf = self.surf
        surf.keys("Ctrl+Shift+n")
        until("the window", lambda: "Private" in "".join(w.name for w in surf.all(role=None) if w.name))
        page = surf.go(self.web.url("/4"))
        page.js("document.cookie = 'private=1; max-age=999'")
        surf.keys("Ctrl+w")
        until("one window", lambda: len(surf.windows()) == 1)
        page = surf.go(self.web.url("/1"))
        self.assertNotIn("private", page.js("document.cookie"))
        surf.keys("Ctrl+h")
        dialog = surf.dialog("History")
        until("the other page", lambda: dialog.all("Tab 1"))
        self.assertFalse(dialog.all("Tab 4"))
        surf.close("History")
