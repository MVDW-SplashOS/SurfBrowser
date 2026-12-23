"""Tor windows, with a stand-in for tor (fake_tor.py)."""

import os
import shutil
import unittest

from surf import SurfTest, own_cef, until

TOR = os.path.join(os.path.dirname(os.path.realpath(__file__)), "fake_tor.py")


@own_cef
class TorTest(SurfTest):
    pages = {"/": "<title>Hidden</title><p>over tor"}
    env = {"SURF_TOR": None}

    @classmethod
    def before(cls):
        # (found on the PATH, with the lists of countries it comes with)
        for file in ("bin/tor", "share/tor/geoip", "share/tor/geoip6"):
            os.makedirs(os.path.dirname(cls.surf.path(file)), exist_ok=True)
            shutil.copy(TOR, cls.surf.path(file))
        cls.surf.extra["PATH"] = cls.surf.path("bin") + ":" + os.environ["PATH"]
        cls.surf.extra["SURF_E2E_WEB"] = f"127.0.0.1:{cls.web.port}"

    def test_a_tor_window(self):
        surf = self.surf
        surf.keys("Alt+Shift+n")
        surf.find("Tor Window")
        until("the connection", lambda: "tor: Connected" in surf.output())
        surf.go("http://surfhidden.onion/")
        until("the page", lambda: "Hidden" in surf.tabs())
        surf.click("Tor Circuit for This Site", "button")
        surf.containing("Germany")
        surf.click("New Circuit for This Site", "button")
        until("a new one", lambda: "new Tor circuit for surfhidden.onion: yes" in surf.output())
        surf.page("http://surfhidden.onion/")
        surf.do("win.new-site-circuit")
        surf.page("http://surfhidden.onion/")
        # one of the ordinary web, over two routes
        surf.enter("http://surfplain.net/")
        surf.click("Continue to HTTP Site", "button")
        surf.page("http://surfplain.net/")
        surf.click("Tor Circuit for This Site", "button")
        surf.containing("Exit")
        surf.containing("a second route to the same exit")
        surf.keys("Esc")
        surf.do("win.new-tor-circuits")
        surf.page("http://surfplain.net/")
        for w in surf.windows():
            if "win.new-tor-circuits" in w.actions():
                surf.do("win.close-tab", w)
        until("the session's end", lambda: "Tor session ended" in surf.output())


class NoTorTest(SurfTest):
    env = {"SURF_TOR": TOR, "SURF_E2E_TOR_FAILS": "1"}

    def test_tor_that_does_not_start(self):
        surf = self.surf
        surf.app_do("new-tor-window")
        surf.containing("No network here")
        surf.click("Try Again", "button")
        surf.containing("No network here")


class MissingTorTest(SurfTest):
    """No program at the place given, and no folder to keep its state in."""

    env = {"SURF_TOR": "/nonexistent/tor"}

    def test_it_says_why(self):
        surf = self.surf
        surf.app_do("new-tor-window")
        surf.containing("Tor did not start")
        folder = surf.path("cache/surf-browser/tor")
        shutil.rmtree(folder)
        with open(folder, "w") as f:
            f.write("in the way")
        surf.click("Try Again", "button")
        surf.containing("Cannot create Tor’s folder" if surf.all(lambda n: "Tor’s folder" in n) else "Cannot create Tor's folder")


@unittest.skipIf(shutil.which("tor") or os.path.exists("/usr/sbin/tor"), "this computer has tor")
class NoProgramTest(SurfTest):
    env = {"SURF_TOR": None}

    def test_it_says_so(self):
        self.surf.app_do("new-tor-window")
        self.surf.containing("Tor is not installed")
