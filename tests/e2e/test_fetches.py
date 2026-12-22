"""What Surf itself gets from the internet (from the tests' web server)."""

import hashlib
import json
import os

from surf import SurfTest, until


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
            f.write("name,url,username,password\na,https://a.example/,ann,password1\nb,https://b.example/,bob,password1\n")
        surf.do("win.passwords")
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(file)
        surf.containing("2")
        surf.click("Close", "button") if surf.all(role="alert") else None
        surf.do("passwords.checkup", surf.dialog("Passwords"))
        surf.click("Check Passwords", "button")
        until(
            "the request", lambda: any("pwnedpasswords.com/range/" + self.leaked[:5] in u for _, u in self.web.requests)
        )
        surf.containing("breach")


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
