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
