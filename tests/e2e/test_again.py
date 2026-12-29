"""What Surf does again after some hours (here seconds), what it does when
it cannot write or start, and restarts asked for by a page."""

import json
import os
import subprocess
import time

from surf import SurfTest, binary, until
from test_blocking import FreshListsTest
from test_fetches import UpdateTest
from test_paywalls import RULES, UPDATES

LISTS = {
    **FreshListsTest.pages,
    "https://malware-filter.gitlab.io/malware-filter/phishing-filter-domains.txt": "".join(f"phish{i}.example\n" for i in range(120)),
    UPDATES: ("application/json", json.dumps(RULES)),
}


class ListsAgainTest(SurfTest):
    env = {"SURF_NO_LIST_UPDATES": None, "SURF_TEST_EVERY": "2"}
    pages = LISTS

    def times(self, what):
        return sum(what in address for _, address in self.web.requests)

    def test_what_is_old_comes_again(self):
        surf = self.surf
        kept = {
            "sites_updated.json": os.path.join(surf.data, "paywall/sites_updated.json"),
            "urlhaus": surf.path("cache/surf-browser/safe-browsing/malware.txt"),
            "easylist.txt": os.path.join(surf.data, "adblock/lists/easylist.txt"),
        }
        for name, file in kept.items():
            until(name, lambda f=file: os.path.exists(f), 40)
        time.sleep(1)
        before = {name: self.times(name) for name in kept}
        time.sleep(5)  # (looked at twice)
        self.assertEqual({name: self.times(name) for name in kept if name != "easylist.txt"}, {n: before[n] for n in before if n != "easylist.txt"}, "they are of today")
        for file in kept.values():
            os.utime(file, (1, 1))
        for name in ("sites_updated.json", "urlhaus"):
            until(f"{name} again", lambda n=name: self.times(n) > before[n], 20)


class NowhereToKeepListsTest(SurfTest):
    """Folders nobody can write in, and a broken file of the user's."""

    env = {"SURF_NO_LIST_UPDATES": None, "SURF_PAYWALL_DIR": "/proc/none", "SURF_SAFE_BROWSING_DIR": "/proc/none"}
    pages = LISTS

    @classmethod
    def before(cls):
        folder = os.path.join(cls.surf.data, "adblock/lists")
        os.makedirs(folder)
        with open(os.path.join(folder, "mine.txt"), "w") as f:
            f.write("/ads/*\n")
        with open(os.path.join(folder, "../resources.json"), "w") as f:
            f.write("{")

    def test_it_says_so(self):
        for said in ("content blocking off: ", "paywall: cannot update the rules: ", "safe browsing: cannot update malware.txt: "):
            until(said, lambda s=said: s in self.surf.output(), 40)


class UpdateAgainTest(UpdateTest):
    """GitHub is asked again, and what it says next counts."""

    env = {"SURF_TEST_EVERY": "3"}
    answer = "new"

    @classmethod
    def before(cls):
        super().before()
        url = "https://api.github.com/repos/MVDW-SplashOS/SurfBrowser/releases"
        _, new = cls.web.pages[url]
        old = new.replace("2030-01-01", "1960-01-01")

        def releases(request):
            if cls.answer == "broken":
                return 500, {}, "sorry"
            if request.headers.get("if-none-match") == cls.answer:
                cls.unchanged = True
                return 304, {}, ""
            return 200, {"etag": cls.answer}, ("application/json", new if cls.answer == "new" else old)

        cls.web.pages[url] = releases

    def test_it_is_installed(self):
        surf, cls = self.surf, type(self)
        offered = lambda: surf.all("Update", "button")  # noqa: E731
        until("the banner", offered, 30)
        until("the same answer", lambda: getattr(cls, "unchanged", False), 20)
        self.assertTrue(offered())
        # closed: the next answers do not bring it back, the user's question does
        surf.click("Dismiss", "button")
        until("the banner to close", lambda: not offered())
        cls.unchanged = False
        until("the same answer", lambda: cls.unchanged, 20)
        time.sleep(1)
        self.assertFalse(offered())
        surf.app_do("check-for-updates")
        until("the banner again", offered)
        surf.containing("There is a new version of Surf", wait=30)
        surf.answer("There is a new version of Surf", "Close")
        cls.answer = "old"
        until("the banner to go", lambda: not offered(), 20)
        cls.answer = "broken"
        until("the warning", lambda: "update: cannot look for a new AppImage" in surf.output(), 20)


class SlowUpdateTest(UpdateTest):
    """The download is shown; then the file cannot be put in place."""

    @classmethod
    def before(cls):
        super().before()
        url = next(u for u in cls.web.pages if u.endswith("v9/Surf-x86_64.AppImage"))
        n = len(cls.new) // 4
        cls.web.pages[url] = ("application/octet-stream", [cls.new[:n], cls.new[n : 2 * n], cls.new[2 * n : 3 * n], cls.new[3 * n :]])

    env = {"SURF_TEST_EVERY": "2"}

    def test_it_is_installed(self):
        surf = self.surf
        surf.find("Update", "button", wait=60).click()
        surf.containing("25%", wait=20)
        os.remove(self.image)
        os.makedirs(os.path.join(self.image, "in the way"))
        surf.containing("Surf could not be updated: ", wait=20)
        self.assertFalse(os.path.exists(self.image.replace(".AppImage", ".AppImage.part")))


DENIED = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><deny own="*"/></policy></busconfig>"""


class CannotRunTest(SurfTest):
    def run_with(self, *args, **env):
        r = subprocess.run(
            [binary(), *args], env={**self.surf.environment(), **env}, capture_output=True, text=True, timeout=40
        )
        return r.returncode, r.stderr

    def test_the_bus_refuses_its_name(self):
        config = self.surf.path("bus.conf")
        with open(config, "w") as f:
            f.write(DENIED)
        bus = subprocess.Popen(
            ["dbus-daemon", f"--config-file={config}", "--nofork", "--print-address"], stdout=subprocess.PIPE, text=True
        )
        self.addCleanup(bus.wait)
        self.addCleanup(bus.terminate)
        code, said = self.run_with(DBUS_SESSION_BUS_ADDRESS=bus.stdout.readline().strip())
        bus.stdout.close()
        self.assertEqual(code, 1, said[-1500:])
        self.assertIn("cannot register ", said)

    def test_the_profile_is_in_use(self):
        # (on another bus nothing tells the one that runs)
        profile = os.path.join(self.surf.data, "profile")
        for args in ((), ("--sign-in=" + self.surf.path("answer"),)):
            with self.subTest(args):
                code, said = self.run_with(*args, DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent", SURF_PROFILE_DIR=profile)
                self.assertEqual(code, 1, said[-1500:])
                self.assertIn("cannot start the web engine", said)

    def test_the_log_without_a_folder_for_it(self):
        env = self.surf.environment()
        del env["XDG_STATE_HOME"]
        env.update(DISPLAY=":987", WAYLAND_DISPLAY="", GDK_BACKEND="x11")
        subprocess.run([binary()], env=env, capture_output=True, timeout=30)
        with open(self.surf.path(".local/state/surf-browser/surf-browser.log")) as f:
            self.assertIn("cannot start GTK", f.read())


class RelaunchTest(SurfTest):
    """chrome://flags' Relaunch, with windows of other kinds open."""

    env = {"SURF_TEST_MESSAGES": "1"}
    settings = {"startup": "continue"}
    pages = {"/": "<title>Shop</title><p>text</p>"}

    def test_it_restarts(self):
        from gi.repository import GLib

        surf = self.surf
        surf.go(self.web.url("/"))
        time.sleep(1)
        starts = surf.output().count("session: ")
        surf.do("win.devtools-console")
        surf.app_do("about")
        time.sleep(1)
        surf.app_do("test-message", GLib.Variant("s", json.dumps({"type": "restart"})))
        until("a new start", lambda: surf.output().count("session: ") > starts, 40)
        until("the tab", lambda: "Shop" in surf.tabs(), 40)
