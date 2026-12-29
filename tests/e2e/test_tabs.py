"""Tab groups, pins, the tabs' menu, and private windows."""

import time

from surf import SurfTest, until

PAGES = {f"/{n}": f"<title>Tab {n}</title><a id=l href=/{n % 4 + 1}>next" for n in range(1, 5)}


class TabMenuTest(SurfTest):
    pages = PAGES

    def setUp(self):
        surf = self.surf
        while len(surf.tabs()) > 1:
            n = len(surf.tabs())
            surf.keys("Ctrl+w")
            until("a tab less", lambda n=n: len(surf.tabs()) < n)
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


class TabStripTest(SurfTest):
    """The mouse on the tabs, and in the free space around them."""

    pages = {f"/{i}": f"<title>Tab {i}</title>" for i in range(1, 5)}
    ON, ABOVE = 23, 2  # (heights)

    def setUp(self):
        super().setUp()
        for i in range(1, 5) if len(self.surf.tabs()) < 4 else ():
            self.surf.keys("Ctrl+t")
            self.surf.go(self.web.url(f"/{i}"))
        time.sleep(0.7)

    def plus(self):
        return self.surf.find("New Tab", "button").spot()[0] + 8

    def press(self, x, y, button=1):
        self.surf.input.move(x, y)
        time.sleep(0.4)
        self.surf.input.button(button, 1)
        time.sleep(0.5)

    def release(self, button=1):
        self.surf.input.button(button, 0)
        time.sleep(0.5)

    def test_the_new_tab_button_follows_a_close(self):
        surf = self.surf
        before, tabs = self.plus(), len(surf.tabs())
        x = surf.all("Close Tab", "button")[-2].spot()[0] + 15
        surf.input.click(x - 60, self.ON)
        time.sleep(0.5)
        surf.input.move(x, self.ON)
        time.sleep(0.4)
        surf.input.click(x, self.ON)
        until("the tab gone", lambda: len(surf.tabs()) == tabs - 1)
        # (the pointer still where the tab was)
        until("the button beside the last tab", lambda: self.plus() < before - 150)

    def test_the_mouses_back_button(self):
        surf = self.surf
        self.web.pages.update({"/before": "<title>Before</title>", "/after": "<title>After</title>"})
        surf.go(self.web.url("/before"))
        surf.go(self.web.url("/after"))
        self.press(600, 500, 8)
        time.sleep(0.5)
        self.assertIn("After", surf.tabs())
        self.release(8)
        until("the page before", lambda: "Before" in surf.tabs())
        surf.input.click(600, 500, 9)
        until("the page after", lambda: "After" in surf.tabs())

    def test_a_press_counts_when_let_go(self):
        surf = self.surf
        tabs = len(surf.tabs())
        self.press(self.plus(), self.ABOVE)
        self.assertEqual(len(surf.tabs()), tabs)
        self.release()
        until("the new tab", lambda: len(surf.tabs()) == tabs + 1)
        # dragged: the window moves, and there is no new tab
        window = surf.input.windows()[-1]
        place = surf.input.geometry(window)
        surf.input.drag(self.plus(), self.ABOVE, self.plus() + 60, self.ABOVE + 40)
        until("the window to move", lambda: surf.input.geometry(window)[:2] != place[:2], 5)
        self.assertEqual(len(surf.tabs()), tabs + 1)
        surf.input.place(window, *place)
        time.sleep(0.5)
        # a middle click above a tab closes it, when let go
        self.press(100, self.ABOVE, 2)
        self.assertEqual(len(surf.tabs()), tabs + 1)
        self.release(2)
        until("the tab gone", lambda: len(surf.tabs()) == tabs)


class NewTabPageTest(SurfTest):
    pages = {"/": "<title>Often Seen</title>"}

    def test_z_a_tile_and_its_removal(self):
        surf = self.surf
        while len(surf.tabs()) > 1:
            n = len(surf.tabs())
            surf.keys("Ctrl+w")
            until("a tab less", lambda n=n: len(surf.tabs()) < n)
        surf.go(self.web.url("/"))
        for button in (1, 3):
            surf.keys("Ctrl+t")
            surf.point(surf.find("L Often Seen", "button"), button)
            if button == 1:
                until("its page", lambda: surf.tabs().count("Often Seen") == 2)
        surf.menu("tile.remove")
        surf.gone("L Often Seen", "button")
        for _ in range(2):
            surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_a_tiles_middle_click(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        # (named by its letter and title)
        until("the tile", lambda: surf.all("L Often Seen", "button"))
        x, y = surf.find("L Often Seen", "button").spot()
        surf.input.move(x, y)
        time.sleep(0.4)
        surf.input.button(2, 1)
        time.sleep(0.5)
        self.assertEqual(len(surf.tabs()), 2)
        surf.input.button(2, 0)
        until("its page in a new tab", lambda: len(surf.tabs()) == 3)
        until("it loaded", lambda: surf.tabs().count("Often Seen") == 2)
