"""What Surf itself gets from the internet (from the tests' web server)."""

import hashlib
import json
import os
import shutil

from surf import SurfTest, binary, until


class SuggestionsTest(SurfTest):
    """The search engine's suggestions."""

    settings = {"search-suggestions": True}
    pages = {}

    def test_nothing_comes_when_there_is_no_answer(self):
        self.surf.keys("Ctrl+l")
        self.surf.type("surf boards")
        self.surf.containing("surf boards")


class CheckupTest(SurfTest):
    """Password Checkup: only the start of a hash leaves the computer."""

    leaked = hashlib.sha1(b"password1").hexdigest().upper()
    pages = {
        f"https://api.pwnedpasswords.com/range/{leaked[:5]}": ("text/plain", f"{leaked[5:]}:1234\r\n{'0' * 35}:0"),
        "/": "<title>x</title>",
    }

    def test_a_leaked_password(self):
        surf = self.surf
        file = surf.path("passwords.csv")
        with open(file, "w") as f:
            f.write("name,url,username,password\na,https://a.example/,ann,password1\nb,https://b.example/,bob,password1\nc,https://c.example/,cid,password1\nd,https://d.example/,dan,Long-and-Fine-9271\n")
        # (at first the service does not answer)
        service = f"https://api.pwnedpasswords.com/range/{self.leaked[:5]}"
        page = self.web.pages.pop(service)
        surf.do("win.passwords")
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(file)
        surf.answer("4 passwords imported.", "Close")
        surf.do("passwords.checkup", surf.dialog("Passwords"))
        surf.click("Check Passwords", "button")
        surf.answer("Could Not Check the Passwords", "Close")
        self.assertTrue(any("pwnedpasswords.com/range/" in u for _, u in self.web.requests))
        self.web.pages[service] = page
        self.web.pages["https://api.pwnedpasswords.com/range/" + hashlib.sha1(b"Long-and-Fine-9271").hexdigest().upper()[:5]] = ("text/plain", "")
        surf.click("Check Passwords", "button")
        surf.containing("seen 1,234 times in leaks")
        surf.containing("also used on 2 other sites")
        self.assertTrue(any(u.endswith("/range/" + self.leaked[:5]) for _, u in self.web.requests))
        surf.click("Change Password", "button")
        surf.gone("Password Checkup", "dialog")


class UpdateTest(SurfTest):
    """A newer AppImage, offered and installed."""

    new = b"\x7fELF the new one" * 100
    settings = {"appimage-updates": "ask"}
    pages = {}

    @classmethod
    def before(cls):
        cls.image = cls.surf.path("Surf-x86_64.AppImage")
        with open(cls.image, "wb") as f:
            f.write(b"\x7fELF the old one")
        cls.surf.extra["APPIMAGE"] = cls.image
        os.utime(cls.image, (1, 1))
        url = "https://github.com/MVDW-SplashOS/SurfBrowser/releases/download/v9/Surf-x86_64.AppImage"
        asset = {
            "name": "Surf-x86_64.AppImage", "state": "uploaded", "updated_at": "2030-01-01T00:00:00Z",
            "browser_download_url": url, "digest": "sha256:" + hashlib.sha256(cls.new).hexdigest(), "size": len(cls.new),
        }  # fmt: skip
        releases = [{"draft": False, "assets": [asset]}]
        cls.web.pages["https://api.github.com/repos/MVDW-SplashOS/SurfBrowser/releases"] = (
            "application/json", json.dumps(releases))  # fmt: skip
        cls.web.pages[url] = ("application/octet-stream", cls.new)

    def test_it_is_installed(self):
        surf = self.surf
        button = until("the banner", lambda: surf.all(lambda n: n in ("Update", "Install", "Update Now"), "button"), 60)
        button[0].click()
        until("the new file", lambda: open(self.image, "rb").read() == self.new, 30)


class CheckForUpdatesTest(UpdateTest):
    """The main menu's Check for Updates, with looking by itself off."""

    settings = {"appimage-updates": "never"}
    LIST = "[Adblock Plus 2.0]\n" + "".join(f"||ads{i}.example^\n" for i in range(20))

    def asked_for(self, part):
        return [u for _, u in self.web.requests if part in u]

    def check(self):
        self.surf.app_do("check-for-updates")
        self.surf.find("Check for Updates", role=None)

    def test_it_is_installed(self):
        surf, web = self.surf, self.web
        self.assertFalse(self.asked_for("api.github.com") + self.asked_for("easylist"))
        # nothing answers for the lists yet
        self.check()
        surf.containing("There is a new version of Surf", wait=30)
        surf.containing("Some filter lists could not be fetched")
        surf.answer("There is a new version of Surf", "Close")
        surf.find("Update", "button")
        # all there, fetched again though new; and this Surf is the newest
        for site in ("easylist.to/easylist/", "ublockorigin.github.io/uAssetsCDN/filters/"):
            for name in ("easylist", "easyprivacy", "filters.min", "privacy.min", "unbreak.min", "quick-fixes.min", "badware.min"):
                web.pages[f"https://{site}{name}.txt"] = self.LIST
        resource = {"aliases": [], "kind": {"mime": "application/javascript"}, "content": ""}
        web.pages["https://github.com/MVDW-SplashOS/SurfBrowser/releases/download/adblock-resources/resources.json"] = json.dumps(
            [{"name": f"none{i}.js", **resource} for i in range(20)])  # fmt: skip
        web.pages["https://api.github.com/repos/MVDW-SplashOS/SurfBrowser/releases"] = ("application/json", "[]")
        for times in (2, 3):
            self.check()
            surf.containing("Surf is up to date.", wait=30)
            surf.containing("The filter lists are up to date.")
            surf.answer("Surf is up to date.", "Close")
            self.assertEqual(len(self.asked_for("easylist/easylist.txt")), times)


class RefusedUpdateTest(UpdateTest):
    """What was downloaded is not what GitHub said: the old one stays."""

    @classmethod
    def before(cls):
        super().before()
        url = next(u for u in cls.web.pages if u.endswith("v9/Surf-x86_64.AppImage"))
        cls.web.pages[url] = ("application/octet-stream", b"something else")

    def test_it_is_installed(self):
        self.surf.find("Update", "button", wait=60).click()
        self.surf.containing("Surf could not be updated: the download is not complete")
        with open(self.image, "rb") as f:
            self.assertEqual(f.read(), b"\x7fELF the old one")
        self.assertFalse(os.path.exists(self.image + ".part"))
        self.surf.click("Dismiss", "button")
        self.surf.gone(lambda n: "could not be updated" in n, "label")


class UpdateByItselfTest(UpdateTest):
    """Installed without asking; the restart starts the new one."""

    settings = {"appimage-updates": "install"}
    new = f'#!/bin/sh\necho "the new one starts"\nexec "{binary()}" "$@"\n'.encode()

    def test_it_is_installed(self):
        surf = self.surf
        surf.find("Surf is updated. Restart it to use the new version", wait=60)
        surf.click("Restart", "button")
        until("the new one", lambda: "the new one starts" in surf.output() and surf.targets(), 40)


class DesktopFileTest(SurfTest):
    """An AppImage that is the default browser has a desktop file."""

    pages = {}

    def setUp(self):
        self.apps = self.surf.path("data/applications")
        shutil.rmtree(self.apps, ignore_errors=True)
        os.makedirs(self.apps)
        self.ours = os.path.join(self.apps, "com.splashos.Surf.desktop")
        self.image = self.surf.path("Surf.AppImage")
        self.default("com.splashos.Surf.desktop")

    def default(self, id):
        with open(self.surf.path("config/mimeapps.list"), "w") as f:
            f.write(f"[Default Applications]\nx-scheme-handler/https={id}\n")

    def start(self, image):
        with open(image, "wb") as f:
            f.write(b"\x7fELF")
        os.chmod(image, 0o755)  # (else no desktop file that starts it counts)
        self.surf.extra["APPIMAGE"] = image
        self.surf.restart()

    def text(self, file):
        with open(file) as f:
            return f.read()

    def test_it_is_made_and_follows(self):
        self.start(self.image)
        self.assertIn(f'Exec="{self.image}" %U', self.text(self.ours))
        self.assertTrue(os.path.exists(self.surf.path("data/icons/hicolor/scalable/apps/com.splashos.Surf.svg")))
        moved = self.surf.path("Moved.AppImage")
        self.start(moved)
        self.assertIn(f'Exec="{moved}" %U', self.text(self.ours))
        # another one starts it too (Gear Lever's): that is enough
        with open(os.path.join(self.apps, "gear.desktop"), "w") as f:
            f.write(f"[Desktop Entry]\nType=Application\nName=Surf\nExec={moved} %U\n")
        self.surf.restart()
        self.assertFalse(os.path.exists(self.ours))
        self.assertIn("x-scheme-handler/https=gear.desktop", self.text(self.surf.path("config/mimeapps.list")))

    def test_the_users_own_stays(self):
        with open(self.ours, "w") as f:
            f.write("[Desktop Entry]\nName=Mine\n")
        self.start(self.image)
        self.assertIn("Mine", self.text(self.ours))

    def test_another_browser_is_the_default(self):
        self.default("other.desktop")
        self.start(self.image)
        self.assertFalse(os.path.exists(self.ours))
