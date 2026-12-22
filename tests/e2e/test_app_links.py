"""Links for other apps (mailto:, steam:, a game's own): asked about, opened."""

import os
import stat
import time

from surf import SurfTest, own_cef, until

GAME = "game-player:1+launchmode:play+gameinfo:AB%20C+placeId:42"
PAGES = {
    "/": f"<title>Game</title><body><a id=link href='{GAME}'>play</a><p><a id=tab target=_blank href='{GAME}'>tab</a>"
    "<p><a id=mail href='mailto:ann@example.com'>mail</a><p><a id=none href='nobody-has-this:x'>none</a>"
    "<p><a id=bad href='vbscript:x'>bad</a>"
    "<p><button id=play onclick=\"fetch('/ticket').then(r => r.text()).then(url => {"
    " const f = document.createElement('iframe'); f.style.display = 'none'; f.src = url; document.body.append(f) })\">"
    "Play</button>",
    "/ticket": ("text/plain", GAME.encode()),
    "/moved": (302, {"location": GAME}, ""),
    "/around": lambda r: f"<title>Around</title><iframe src='http://127.0.0.1:{r.headers['host'].split(':')[1]}/'>",
}


class AppLinksTest(SurfTest):
    pages = PAGES

    @classmethod
    def before(cls):
        apps = cls.surf.path("data/applications")
        os.makedirs(apps, exist_ok=True)
        cls.got = cls.surf.path("got")
        client = cls.surf.path("client")
        with open(client, "w") as f:
            f.write(f'#!/bin/sh\necho "$1" >> "{cls.got}"\n')
        os.chmod(client, stat.S_IRWXU)
        with open(apps + "/game.desktop", "w") as f:
            f.write(
                f"[Desktop Entry]\nType=Application\nName=Game Client\nExec={client} %u\n"
                "MimeType=x-scheme-handler/game-player;x-scheme-handler/mailto;\n"
            )
        with open(apps + "/mimeapps.list", "w") as f:
            f.write(
                "[Default Applications]\nx-scheme-handler/game-player=game.desktop\nx-scheme-handler/mailto=game.desktop\n"
            )

    def setUp(self):
        super().setUp()
        if os.path.exists(self.got):
            os.remove(self.got)
        self.page = self.surf.go(self.web.url("/"))

    def opened(self, *links):
        def read():
            with open(self.got) as f:
                return f.read().split("\n")[:-1]

        until("the app", lambda: read() == list(links))

    def quiet(self):
        time.sleep(1.5)
        assert not self.surf.all("Open Game Client?"), "asked"
        assert not os.path.exists(self.got), "opened"

    def test_1_a_link(self):
        self.surf.press(self.page, "#link")
        self.surf.answer("Open Game Client?", "Cancel")
        self.quiet()
        self.surf.press(self.page, "#link")
        self.surf.answer("Open Game Client?", "Open")
        self.opened(GAME)
        assert self.page.js("document.title") == "Game"

    def test_2_a_hidden_frame_after_a_fetch(self):
        """As Roblox does it."""
        self.surf.press(self.page, "#play")
        self.surf.answer("Open Game Client?", "Open")
        self.opened(GAME)

    def test_3_a_new_tab(self):
        surf = self.surf
        tabs = len(surf.all(role="page tab"))
        surf.press(self.page, "#tab")
        surf.answer("Open Game Client?", "Open")
        self.opened(GAME)
        assert len(surf.all(role="page tab")) == tabs, "an empty tab was left"

    def test_4_a_redirect(self):
        self.page.js("location = '/moved'; 0")
        self.surf.answer("Open Game Client?", "Open")
        self.opened(GAME)

    def test_5_told_no(self):
        """Without a click it does not ask again."""
        go = f"location = '{GAME}'; 0"
        self.page.js(go)
        self.surf.answer("Open Game Client?", "Cancel")
        time.sleep(1)
        self.page.js(go)
        self.quiet()
        self.surf.press(self.page, "body")
        self.page.js(go)
        self.surf.answer("Open Game Client?", "Cancel")

    def test_6_mail_opens_at_once(self):
        self.surf.press(self.page, "#mail")
        self.opened("mailto:ann@example.com")

    def test_7_no_app(self):
        self.surf.press(self.page, "#none")
        self.surf.answer("No App for This Link", "Close")
        self.surf.press(self.page, "#bad")
        self.quiet()

    def test_8_always(self):
        surf = self.surf
        surf.press(self.page, "#link")
        surf.containing("Open Game Client?")
        time.sleep(0.5)
        surf.keys("Up")
        surf.keys("space")
        time.sleep(0.5)
        surf.answer("Open Game Client?", "Open")
        self.opened(GAME)
        time.sleep(1)
        surf.press(self.page, "#link")
        self.opened(GAME, GAME)
        # a frame of another site is still asked about
        os.remove(self.got)
        page = surf.go(self.web.url("/around", host="127.0.0.1"))
        frame = f"http://localhost:{self.web.port}/"
        page.js(f"document.querySelector('iframe').src = '{frame}'; 0")
        time.sleep(1.5)
        page.js(f"document.querySelector('iframe').src = '{GAME}'; 0")
        surf.answer("localhost wants to open", "Cancel")
        self.quiet()
        # and it is in Site Settings, to take back
        self.page = surf.go(self.web.url("/"))
        surf.click("Site Settings", "toggle button")
        surf.containing("Open Game Client without asking")
        surf.click("Reset Permissions", "button")
        time.sleep(1)
        surf.press(self.page, "#link")
        surf.answer("Open Game Client?", "Cancel")
        self.quiet()

    @own_cef
    def test_9_private(self):
        surf = self.surf
        surf.keys("Ctrl+Shift+n")
        time.sleep(2)
        page = surf.go(self.web.url("/"))
        surf.press(page, "#link")
        surf.answer("Open Game Client?", "Open")
        self.opened(GAME)
