"""The window itself: its actions, dragging tabs, dropping text."""

import time

from surf import SurfTest, own_cef, until

PAGES = {f"/{i}": f"<title>Tab {i}</title><body style='height:5000px'><a id=a href=/1>drag me</a>" for i in range(1, 6)}


class WindowTest(SurfTest):
    pages = PAGES

    def open(self, n):
        for i in range(1, n + 1):
            if i > 1:
                self.surf.keys("Ctrl+t")
            self.surf.go(self.web.url(f"/{i}"))

    def tab(self, name):
        return self.surf.find(name, "page tab").spot()

    def test_1_actions(self):
        surf = self.surf
        self.open(3)
        for action in (
            "zoom-in", "zoom-out", "zoom-reset", "hard-reload", "empty-cache-reload", "stop", "next-tab", "previous-tab",
            "last-tab", "home", "back", "forward", "duplicate-tab", "mute-tab", "close-tab", "reopen-tab", "view-source",
        ):  # fmt: skip
            if any(f"win.{action}" in w.actions() for w in surf.windows()):
                surf.do(f"win.{action}")
                time.sleep(0.3)
        for keys in ("Ctrl+Tab", "Ctrl+Shift+Tab", "Alt+1", "Ctrl+1", "Ctrl+9", "Ctrl+Page_Down", "Ctrl+Shift+Page_Up"):
            surf.keys(keys)

    def test_2_reordering_and_detaching(self):
        surf = self.surf
        surf.restart()
        self.open(3)
        x1, y1 = self.tab("Tab 1")
        x3, y3 = self.tab("Tab 3")
        surf.input.drag(x1, y1, x3 + 40, y3)
        time.sleep(0.7)
        x1, y1 = self.tab("Tab 2")
        # into the page: a window of its own
        surf.input.drag(x1, y1, 640, 500, 20)
        until("a second window", lambda: len([w for w in surf.windows() if "win.new-tab" in w.actions()]) == 2)

    def test_3_hovering_and_scrolling(self):
        surf = self.surf
        surf.restart()
        self.open(2)
        surf.input.move(*self.tab("Tab 1"))
        time.sleep(1.5)
        surf.input.move(*self.tab("Tab 2"))
        time.sleep(0.6)
        surf.input.click(*self.tab("Tab 1"), 2)
        until("one tab", lambda: surf.tabs() == ["Tab 2"])

    def test_4_a_link_dragged_to_the_tabs(self):
        surf = self.surf
        surf.restart()
        page = surf.go(self.web.url("/2"))
        x, y = surf.spot(page, "#a")
        surf.input.drag(x, y, 600, 27, 25)
        time.sleep(1)
        surf.input.drag(x, y, x + 200, y + 200, 25)
        time.sleep(0.5)

    def test_5_the_edge_of_the_window(self):
        surf = self.surf
        surf.restart()
        self.open(2)
        surf.input.click(self.tab("Tab 1")[0], 0)
        surf.input.click(0, 60)


class HoverAndCloseTest(SurfTest):
    """The pointer waits on a tab as its window closes (its card would come
    a moment later: Surf crashed)."""

    pages = PAGES

    def test_a_card_that_comes_too_late(self):
        surf = self.surf
        surf.go(self.web.url("/1"))
        for wait in (0.05, 0.15, 0.25):
            surf.keys("Ctrl+n")
            until("two windows", lambda: len(surf.input.windows()) == 2)
            time.sleep(1)
            surf.enter(self.web.url("/2"))
            until("the page", lambda: len(surf.targets()) == 2)
            time.sleep(1)
            surf.input.move(640, 400)
            surf.input.move(100, 27)
            time.sleep(wait)
            surf.keys("Ctrl+w")
            until("one window", lambda: len(surf.input.windows()) == 1)
            time.sleep(1)
            self.assertIsNone(surf.process.poll())


@own_cef
class HungPageTest(SurfTest):
    pages = {"/": "<title>Hangs</title><button id=b onclick='for(;;);'>hang</button>"}

    def test_it_can_be_stopped(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#b")
        time.sleep(1)
        surf.input.click(640, 500)
        surf.keys("a")
        surf.find("Stop Page", "button", wait=60)
        surf.click("Stop Page", "button")
        time.sleep(1)


@own_cef  # (tabs are put to sleep by its extension host)
class MemorySaverTest(SurfTest):
    pages = PAGES
    env = {"SURF_MEMORY_SAVER_SECONDS": "2"}

    def test_a_tab_sleeps_and_wakes(self):
        surf = self.surf
        self.surf.go(self.web.url("/1"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/2"))
        until("it to sleep", lambda: "put a tab to sleep" in surf.output(), 20)
        surf.point(surf.find("Tab 1", "page tab"))
        surf.page(self.web.url("/1"))
