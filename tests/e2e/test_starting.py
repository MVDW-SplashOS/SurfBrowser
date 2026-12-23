"""How Surf starts: without what it needs, as an app, asked by other apps."""

import glob
import json
import os
import subprocess
import time

from surf import SurfTest, binary, own_cef, until

PAGES = {
    "/": "<title>First</title><p><a id=l href=/new>a link</a><p><textarea id=t rows=5>some words</textarea>"
    "<select id=s><option>one<option>two</select><a id=n href=/new target=_blank>new</a>",
    "/new": "<title>New</title>",
    "/app": "<title>My App</title><link rel=manifest href=/app.json><a id=n href=/new target=_blank>new</a>",
    "/app.json": ("application/manifest+json", '{"name": "My App", "start_url": "/app", "display": "standalone"}'),
}


class CannotStartTest(SurfTest):
    def run_with(self, *args, **env):
        r = subprocess.run(
            [binary(), *args], env={**self.surf.environment(), **env}, capture_output=True, text=True, timeout=30
        )
        return r.returncode, r.stderr

    def test_without_a_display(self):
        for args in ((), ("--sign-in=" + self.surf.path("answer"),)):
            with self.subTest(args):
                code, said = self.run_with(*args, DISPLAY=":987", WAYLAND_DISPLAY="", GDK_BACKEND="x11")
                self.assertEqual(code, 1)
                self.assertIn("cannot start GTK", said)


@own_cef
class AppWindowTest(SurfTest):
    """An installed app: its links to elsewhere open in a window with tabs."""

    pages = PAGES
    settings = {"startup": "new-tab"}

    def windows(self):
        return [w for w in self.surf.windows() if "win.new-tab" in w.actions()]

    def test_alone(self):
        surf = self.surf
        surf.go(self.web.url("/app"))
        surf.do("win.install-app")
        surf.answer("Install as App?", "Install")
        until("its file", lambda: glob.glob(surf.path("data/applications/*app_*.desktop")))
        with open(os.path.join(surf.data, "apps.json")) as f:
            app = json.load(f)[0]
        time.sleep(1)
        surf.restart("--app=" + app["id"])  # (no other window)
        page = surf.page(self.web.url("/app"))
        until("its window", lambda: len(surf.input.windows()) == 1)
        surf.press(page, "#n")
        until("one with tabs", lambda: len(surf.input.windows()) == 2)
        surf.page(self.web.url("/new"))
        # and one for the link of another app, when there is none
        surf.input.focus()
        surf.keys("Ctrl+w")
        until("only the app", lambda: len(surf.input.windows()) == 1)
        surf.press(page, "#n", 3)
        surf.menu("ctx.link-tab")
        until("one with tabs", lambda: len(surf.input.windows()) == 2)
        surf.input.focus()
        surf.keys("Ctrl+w")
        until("only the app", lambda: len(surf.input.windows()) == 1)
        self.assertEqual(surf.launch(self.web.url("/")), 0)
        until("another", lambda: len(surf.input.windows()) == 2)
        surf.page(self.web.url("/"))
        # another site in the app says so in the title
        page.js(f"location = {json.dumps(self.web.url('/new', '127.0.0.1'))}; 0")
        until("its title", lambda: any("127.0.0.1" in w.name for w in surf.windows()))


@own_cef
class OtherWindowsTest(SurfTest):
    """A bookmark in a private window, a link in a Tor window."""

    pages = PAGES
    env = {"SURF_TOR": os.path.join(os.path.dirname(os.path.realpath(__file__)), "fake_tor.py"), "SURF_E2E_TOR_FAILS": "1"}

    def close(self):
        self.surf.do("win.close-tab")  # (of the newest)
        until("one window", lambda: len(self.surf.input.windows()) == 1)

    def test_they_open(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        surf.keys("Enter")
        surf.do("win.bookmarks-bar")
        for kind in ("private", "window"):
            time.sleep(1)
            surf.keys("Esc")  # (the menu of the last time)
            surf.point(surf.find("First", "button"), 3, dy=8)
            surf.menu("bm." + kind, close=False)
            until("its window", lambda: len(surf.input.windows()) == 2)
            time.sleep(1)
            self.close()
        time.sleep(1)
        surf.keys("Esc")
        surf.press(page, "#l", 3)
        surf.menu("ctx.link-tor", close=False)
        until("its window", lambda: len(surf.input.windows()) == 2)
        surf.containing("Tor")


class PageKeysTest(SurfTest):
    """Keys that are the page's, also with more than one tab."""

    pages = PAGES

    def test_start_and_end(self):
        surf = self.surf
        surf.go(self.web.url("/new"))
        surf.keys("Ctrl+t")
        page = surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/app"))
        surf.keys("Ctrl+Shift+Tab")
        surf.press(page, "#t")
        caret = lambda: page.js("(t => [t.selectionStart, t.selectionEnd])(document.querySelector('#t'))")  # noqa: E731
        for keys, wanted in (("Ctrl+End", [10, 10]), ("Ctrl+Home", [0, 0]), ("Ctrl+Shift+End", [0, 10])):
            surf.keys(keys)
            until(keys, lambda w=wanted: caret() == w)
        surf.keys("Right")
        surf.keys("Ctrl+Shift+Home")
        until("all of it", lambda: caret() == [0, 10])
        self.assertEqual(surf.tabs(), ["New", "First", "My App"])


class StockPagesTest(SurfTest):
    """Without Surf's changes to Chromium."""

    pages = PAGES
    env = {"SURF_TEST_STOCK_CEF": "1"}

    def test_a_list_and_a_new_tab(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#s")
        time.sleep(0.5)
        for keys in ("Down", "Enter"):
            surf.keys(keys)
            time.sleep(0.3)
        until("the other", lambda: page.js("document.querySelector('#s').value") == "two")
        surf.press(page, "#n", 2)
        until("its tab", lambda: "New" in surf.tabs())
        self.assertTrue(surf.window.name.startswith("First"))  # (behind this one)

    def test_what_it_cannot(self):
        surf = self.surf
        page = surf.go(self.web.url("/?without"))
        surf.do("win.cast")
        surf.find("Cannot Cast from Here")
        surf.keys("Esc")
        surf.gone("Cannot Cast from Here")
        page.js("document.cookie = 'kept=1; max-age=999'")
        surf.do("win.clear-data")
        dialog = surf.dialog("Clear Browsing Data")
        time.sleep(0.5)
        self.assertFalse(dialog.all("Cookies and Site Data", "check box"))
        surf.click("Cancel", "button")
        surf.gone("Clear Browsing Data", "dialog")
        surf.do("win.clear-data")
        time.sleep(0.5)
        surf.click("Clear", "button")
        surf.gone("Clear Browsing Data", "dialog")
        self.assertIn("kept", page.js("document.cookie"))

    def test_cut_copy_and_paste(self):
        surf = self.surf
        page = surf.go(self.web.url("/?clipboard"))
        text = lambda: page.js("document.querySelector('#t').value")  # noqa: E731
        surf.press(page, "#t")
        for keys in ("Ctrl+a", "Ctrl+c", "Ctrl+End", "Ctrl+v"):
            surf.keys(keys)
            time.sleep(1)
        until("it twice", lambda: text() == "some wordssome words")
        for keys in ("Ctrl+a", "Shift+Delete"):
            surf.keys(keys)
            time.sleep(1)
        until("nothing", lambda: text() == "")
        surf.keys("Shift+Insert")
        until("it again", lambda: text() == "some wordssome words")
        surf.keys("Ctrl+a")
        time.sleep(0.5)
        surf.keys("Ctrl+x")
        until("nothing", lambda: text() == "")
        surf.keys("Ctrl+a")
        surf.keys("Ctrl+c")  # (nothing to copy: what is there stays)
        time.sleep(0.5)
        surf.keys("Ctrl+v")
        until("it again", lambda: text() == "some wordssome words")
