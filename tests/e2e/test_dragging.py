"""Tabs dragged: along the strip, out of the window, into another one."""

import time

from surf import SurfTest, until

PAGES = {f"/{i}": f"<title>Tab {i}</title><p>words {i}" for i in range(1, 15)}


class DraggingTest(SurfTest):
    pages = PAGES
    STRIP = 27  # (its height)

    def setUp(self):
        super().setUp()
        self.surf.restart()

    def open(self, *numbers):
        for i, n in enumerate(numbers):
            if i:
                self.surf.keys("Ctrl+t")
                time.sleep(0.3)
            self.surf.go(self.web.url(f"/{n}"))
        time.sleep(0.7)

    def browsers(self):
        """The tabs of each window."""
        return [[t.name for t in w.all(role="page tab")] for w in self.surf.windows() if "win.new-tab" in w.actions()]

    def order(self):
        """The tabs from left to right (the accessibility bus keeps an older order)."""
        return [t.name for t in sorted(self.surf.window.all(role="page tab"), key=lambda t: t.spot()[0])]

    def tab(self, name):
        return self.surf.find(name, "page tab").spot()

    def drag(self, x0, y0, x1, y1):
        """As a hand does it: the drag starts, goes there, waits, lets go."""
        mouse = self.surf.input
        mouse.move(x0, y0)
        time.sleep(0.3)
        mouse.button(1, 1)
        time.sleep(0.2)
        for i in range(1, 21):
            mouse.move(x0 + (x1 - x0) * i / 20, y0 + (y1 - y0) * i / 20)
            time.sleep(0.03)
        time.sleep(0.5)
        mouse.button(1, 0)
        time.sleep(1)

    def test_1_along_the_strip(self):
        self.open(1, 2, 3)
        x1, y = self.tab("Tab 1")
        self.drag(x1, y, self.tab("Tab 3")[0] + 60, y)
        until("it at the end", lambda: self.order() == ["Tab 2", "Tab 3", "Tab 1"])
        self.surf.input.move(640, 500)
        time.sleep(1)
        x1, y = self.tab("Tab 1")
        self.drag(x1, y, 40, y)
        until("it in front", lambda: self.order() == ["Tab 1", "Tab 2", "Tab 3"])

    def test_2_out_and_into_the_other(self):
        self.open(1, 2, 3)
        self.drag(*self.tab("Tab 2"), 640, 500)
        until("a window of its own", lambda: sorted(self.browsers()) == [["Tab 1", "Tab 3"], ["Tab 2"]])
        time.sleep(1)
        # (the new window is smaller and in front: the old one's strip is right of it)
        x, y = [w for w in self.surf.windows() if w.all("Tab 2", "page tab")][0].all("Tab 2", "page tab")[0].spot()
        ox, oy, *_ = self.surf.input.geometry(self.surf.input.windows()[-1])
        self.drag(ox + x, oy + y, 1080, self.STRIP)
        until("one window again", lambda: self.browsers() == [["Tab 1", "Tab 3", "Tab 2"]])

    def test_3_the_only_tab_stays(self):
        self.open(1)
        self.drag(*self.tab("Tab 1"), 640, 500)
        self.assertEqual(self.browsers(), [["Tab 1"]])

    def test_5_back_on_its_strip(self):
        self.open(1, 2, 3)
        mouse, (x, y), end = self.surf.input, self.tab("Tab 1"), self.tab("Tab 3")[0] + 40
        mouse.move(x, y)
        mouse.button(1, 1)
        for to in ((x + 20, y + 60), (x + 60, 300), (end, 100), (end, y + 10), (end, y), (end + 2, y)):
            mouse.move(*to)
            time.sleep(0.1)
        mouse.button(1, 0)
        until("it at the end", lambda: self.order() == ["Tab 2", "Tab 3", "Tab 1"])
        self.assertEqual(len(self.browsers()), 1)

    def test_6_pinned_ones_stay(self):
        surf = self.surf
        self.open(1, 2, 3)
        surf.point(surf.find("Tab 2", "page tab"), 3)
        until("its menu", lambda: surf.all(role="menu"))
        surf.keys("Esc")
        until("the menu to close", lambda: not surf.all(role="menu"))
        surf.do("tab.pin")
        time.sleep(1)
        for to in ((640, 500), (640, self.STRIP)):
            self.drag(30, self.STRIP, *to)
            self.assertEqual(len(self.browsers()), 1)
            self.assertEqual(len(surf.window.all(role="page tab")), 3)

    def test_7_private_ones_stay_private(self):
        surf = self.surf
        self.open(1)
        surf.keys("Ctrl+Shift+n")
        until("the private window", lambda: len(surf.input.windows()) == 2)
        time.sleep(1)
        self.open(4, 5)
        surf.input.place(surf.input.windows()[-1], 0, 200, 900, 600)
        time.sleep(1)
        x, y = [t for w in surf.windows() for t in w.all("Tab 4", "page tab")][0].spot()
        # on the strip of the normal window: a private window of its own
        self.drag(x, y + 200, 900, self.STRIP)
        until("three windows", lambda: sorted(self.browsers()) == [["Tab 1"], ["Tab 4"], ["Tab 5"]])
        private = [w for w in surf.windows() if w.all("Tab 4", "page tab")][0]
        self.assertTrue(private.all(lambda n: "Private" in n))

    def test_4_given_up(self):
        surf = self.surf
        self.open(1, 2)
        x, y = self.tab("Tab 1")
        surf.input.move(x, y)
        surf.input.button(1, 1)
        for i in range(12):
            surf.input.move(x + 6 * i, y + 12 * i)
            time.sleep(0.03)
        surf.keys("Esc")
        time.sleep(0.3)
        surf.input.button(1, 0)
        time.sleep(1)
        self.assertIsNone(surf.process.poll())


class ManyTabsTest(SurfTest):
    """More tabs than fit: the wheel scrolls them, also beside the tabs."""

    pages = PAGES

    def test_the_wheel(self):
        surf = self.surf
        surf.go(self.web.url("/1"))
        for n in range(2, 15):
            surf.keys("Ctrl+t")
            surf.go(self.web.url(f"/{n}"))
        time.sleep(1)

        def left():
            return min(t.spot()[0] for t in surf.window.all(role="page tab"))

        end = left()
        x = surf.find("New Tab", "button").spot()[0]
        for _ in range(4):
            surf.input.click(x, 27, 4)
        until("the first ones", lambda: left() > end + 100)
        for _ in range(8):
            surf.input.click(x, 27, 5)
        until("the last ones again", lambda: left() <= end + 5)

    def test_z_the_window_moves(self):
        """Dragged by the space above the buttons beside the tabs, and above
        a tab; a click there is still theirs."""
        surf, place = self.surf, (40, 40, 1000, 700)
        window = surf.input.windows()[-1]
        top = lambda: surf.input.geometry(window)[:2]  # noqa: E731
        tabs = len(surf.tabs())
        for name in ("Scroll Tabs Left", "Scroll Tabs Right", "New Tab", "Search Tabs", None):
            with self.subTest(name or "a tab"):
                surf.input.place(window, *place)
                time.sleep(0.7)
                x = surf.find(name, "button").spot()[0] + 8 if name else 300
                surf.input.drag(40 + x, 42, 40 + x + 70, 42 + 50)
                until("the window to move", lambda: top() != (40, 40), 5)
                time.sleep(0.3)
                self.assertGreater(top()[1], 60)
                self.assertEqual(len(surf.tabs()), tabs)
                self.assertFalse(surf.all(role="dialog"))
        surf.input.place(window, *place)
        time.sleep(0.7)
        surf.input.click(40 + surf.find("New Tab", "button").spot()[0] + 8, 42)
        until("a new tab", lambda: len(surf.tabs()) == tabs + 1)


class ToolbarTest(SurfTest):
    """The buttons of the toolbar, with every mouse button."""

    pages = PAGES

    def test_reload_with_the_right_button(self):
        surf = self.surf
        surf.go(self.web.url("/1"))
        for action in ("win.hard-reload", "win.empty-cache-reload"):
            count = len(self.web.requests)
            surf.point(surf.find("Reload", "button"), 3)
            time.sleep(0.5)
            surf.keys("Esc")
            surf.do(action)
            until("the page again", lambda c=count: len(self.web.requests) > c)

    def star(self):
        """(an icon in the address bar, before the tools at its end)"""
        self.surf.input.click(1161, 68)

    def test_the_star(self):
        surf = self.surf
        surf.go(self.web.url("/2"))
        self.star()
        surf.containing("Bookmark Added")
        surf.click("Done", "button")
        surf.click("Main Menu", "toggle button")
        time.sleep(1)
        surf.keys("Esc")
        self.star()
        surf.click("Remove", "button")

    def test_the_extensions_address(self):
        surf = self.surf
        surf.go(self.web.url("/3"))
        surf.enter("chrome://extensions")
        surf.dialog("Extensions")
        surf.close("Extensions")
        self.assertEqual(surf.tabs(), ["Tab 3"])

    def test_full_screen(self):
        surf = self.surf
        surf.go(self.web.url("/4"))
        surf.keys("F11")
        time.sleep(1.5)
        surf.input.move(640, 400)
        time.sleep(0.5)
        surf.input.move(640, 0)
        time.sleep(1.5)
        surf.click("Exit Full Screen (F11)", "button")
        surf.find("Reload", "button")
        surf.keys("F11")
        time.sleep(1.5)
        surf.keys("F11")
        time.sleep(1)
        surf.go(self.web.url("/6"))
