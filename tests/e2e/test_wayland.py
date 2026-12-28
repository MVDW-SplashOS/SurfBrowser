"""In a Wayland session, trying GPU frames (there is only software GL, so the
engine goes back to CPU frames by itself)."""

import os
import re
import subprocess
import time

from gi.repository import Atspi
from pointer import RIGHT, WaylandInput
from surf import SurfTest, binary, until
from test_downloads import slow


class Wayland(SurfTest):
    wayland = True
    env = {"SURF_FRAMES": "dmabuf", "RUST_LOG": "info,surf_engine=debug"}
    pages = {
        "/": "<title>Moving</title><style>@keyframes a{to{margin-left:300px}}p{animation:a 1s infinite}</style><p>text",
        "/slow": lambda request: time.sleep(8) or "<title>Slow</title>",
    }

    def open(self, path):
        assert self.surf.launch(self.web.url(path)) == 0

    def warned(self):
        return bool(self.surf.all("Restart", "button"))

    def marker(self):
        return os.path.exists(self.surf.path("cache/surf-browser/gpu-frames-failed"))


class GpuFramesTest(Wayland):
    def test_pages_are_drawn(self):
        self.open("/")
        until("it", lambda: "Moving" in self.surf.tabs())
        time.sleep(3)
        self.assertFalse(self.warned())
        # a site that takes its time is not the graphics card's fault
        self.open("/slow")
        until("it", lambda: "Slow" in self.surf.tabs(), 30)
        self.assertFalse(self.warned())
        self.assertFalse(self.marker())


class FrameCallbacksTest(Wayland):
    """GTK asks when to draw next. What the desktop never answers is never
    freed, and after three days at 60 a second Surf ended (webview.rs)."""

    env = {**Wayland.env, "WAYLAND_DEBUG": "client"}

    def test_all_are_answered(self):
        self.open("/")
        until("it", lambda: "Moving" in self.surf.tabs())
        time.sleep(5)
        asked, waiting = 0, set()
        for line in self.surf.output().splitlines():
            if new := re.search(r"wl_surface[#@]\d+\.frame\(new id wl_callback[#@](\d+)\)", line):
                asked += 1
                waiting.add(new[1])
            elif gone := re.search(r"wl_display[#@]1\.delete_id\((\d+)\)", line):
                waiting.discard(gone[1])
        self.assertGreater(asked, 20)
        # (one for each window may still be on its way)
        self.assertLess(len(waiting), 5, f"of {asked}")


class SlowStartTest(Wayland):
    """The first page is the slow one: nothing has been drawn before."""

    @classmethod
    def setUpClass(cls):
        cls.settings = {"start-page": "about:blank"}
        super().setUpClass()

    def test_no_warning(self):
        self.open("/slow")
        for _ in range(20):
            self.assertFalse(self.warned())
            time.sleep(0.5)
        self.assertFalse(self.marker())


class NoGpuFramesTest(Wayland):
    """No frames at all: a warning, which goes once they do come."""

    env = {**Wayland.env, "SURF_TEST_NO_FRAMES": "1"}

    def test_no_warning_beside_a_page_that_shows(self):
        self.open("/")
        until("the failure", lambda: "GPU frames do not work" in self.surf.output(), 30)
        until("no warning", lambda: not self.warned())


class SelfTest(Wayland):
    """The way a frame of the graphics card goes, checked pixel by pixel."""

    def test_it_passes(self):
        if not os.access("/dev/udmabuf", os.W_OK):
            self.skipTest("needs /dev/udmabuf")
        for sync in ("finish", "flush"):
            env = {**self.surf.environment(), "SURF_SYNC": sync}
            said = subprocess.run([binary(), "--selftest-dmabuf"], env=env, capture_output=True, text=True, timeout=60)
            if "missing EGL_EXT_image_dma_buf_import" in said.stdout:
                self.skipTest("the graphics driver has no dmabufs")
            self.assertEqual(said.returncode, 0, said.stdout + said.stderr)
            self.assertEqual(said.stdout.count("PASS"), 4, said.stdout)

    def test_without_a_display(self):
        env = {**self.surf.environment(), "WAYLAND_DISPLAY": "none", "DISPLAY": ""}
        said = subprocess.run([binary(), "--selftest-dmabuf"], env=env, capture_output=True, text=True, timeout=60)
        self.assertEqual(said.returncode, 1)
        self.assertIn("no display", said.stdout)


class ComesBackTest(Wayland):
    """A session comes back with a tab that downloads something: the list
    that drops down took every click, and the focus."""

    settings = {"startup": "last-tabs"}
    pages = {
        "/": "<title>Gives</title><body style='margin:0;height:900px' onmousedown='clicks++'>"
        "<script>clicks = 0; setTimeout(() => location.href = '/file.bin', 100)</script>",
        "/file.bin": slow,
    }

    def list_open(self):
        return bool(self.surf.all("Recent Downloads"))

    def page_has_focus(self):
        focused = lambda w: w.node.get_state_set().contains(Atspi.StateType.FOCUSED)  # noqa: E731
        return not [w for w in self.surf.window.tree() if w.role in ("button", "toggle button") and focused(w)]

    def test_every_click_gets_to_the_page(self):
        surf = self.surf
        mouse = WaylandInput()
        self.open("/")
        until("it", lambda: "Gives" in surf.tabs())
        time.sleep(3)
        surf.restart()
        until("the list", self.list_open)
        self.assertTrue(self.page_has_focus())
        page = surf.page(self.web.url("/"))
        time.sleep(0.5)
        for count in (1, 2):
            mouse.click(700, 500)
            until("the click", lambda c=count: page.js("clicks") == c, 3)
        until("the list to go", lambda: not self.list_open(), 3)
        self.assertTrue(self.page_has_focus())

    def test_it_goes_by_itself(self):
        self.surf.restart()
        until("the list", self.list_open)
        until("it to go", lambda: not self.list_open(), 9)
        self.assertTrue(self.page_has_focus())
        # asked for, it stays
        self.surf.click("Downloads", "toggle button")
        time.sleep(6)
        self.assertTrue(self.list_open())


class MenuKeysTest(Wayland):
    """The arrow keys stay in a menu (Down went from a tab's to the toolbar)."""

    def focused(self):
        for window in self.surf.windows():
            for w in window.tree():
                if w.node.get_state_set().contains(Atspi.StateType.FOCUSED):
                    return w
        return None

    def test_in_tab_and_page_menus(self):
        surf = self.surf
        self.open("/")
        until("it", lambda: "Moving" in surf.tabs())
        time.sleep(3)
        mouse = WaylandInput()
        for x, y in ((110, 30), (300, 300)):
            mouse.click(x, y, RIGHT)
            first = until("the menu", lambda: (w := self.focused()) and w.role == "menu item" and w).spot()
            seen = [first]
            for key in ("Down", "Down", "Up"):
                mouse.key(key)
                time.sleep(0.3)
                item = self.focused()
                self.assertEqual(item.role, "menu item")
                seen.append(item.spot())
            self.assertEqual(seen[3], seen[1])
            self.assertEqual(len(set(seen)), 3)
            mouse.key("Escape")
            time.sleep(0.5)


class TouchscreenTest(Wayland):
    """Fingers as the compositor reports them."""

    env = {"RUST_LOG": "info"}
    pages = {"/": "<title>Touch</title><body style='height:5000px'><script>window.seen = []; for (const t of ['touchstart',"
             " 'touchmove', 'touchend', 'touchcancel', 'click']) document.addEventListener(t, e => seen.push(t), {passive: true})"
             "</script>touch"}  # fmt: skip

    def test_tap_scroll_and_taken_away(self):
        surf = self.surf
        self.open("/")
        until("it", lambda: "Touch" in surf.tabs())
        time.sleep(3)
        page = surf.page(self.web.url("/"))
        finger = WaylandInput()
        # (Surf hears of a touchscreen when it is first used)
        finger.touch(0, [(500, 500)])
        time.sleep(1)
        page.js("seen = []; 0")
        finger.touch(0, [(500, 500)])
        until("the tap", lambda: page.js("seen.join()") == "touchstart,touchend,click")
        finger.touch(0, [(500, 600 - 20 * i) for i in range(15)])
        until("it to scroll", lambda: page.js("scrollY") > 100)
        page.js("seen = []; 0")
        finger.touch(0, [(500, 400), (500, 401), None])
        until("the end", lambda: "touchcancel" in page.js("seen.join()"))
        # (one that began on the toolbar is not the page's)
        page.js("seen = []; 0")
        finger.touch(0, [(300, 70), (300, 300), (300, 400)])
        time.sleep(0.5)
        self.assertNotIn("touchstart", page.js("seen.join()"))
