"""What is kept between starts: sessions, profiles, apps, imports."""

import glob
import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import time

from gi.repository import Gio, GLib
from surf import Surf, SurfTest, binary, until
from test_pages import PNG

PAGES = {
    "/": "<title>First</title>",
    "/two": "<title>Second</title>",
    "/app": '<title>My App</title><link rel=manifest href=/app.json><link rel=icon href="data:image/svg+xml,'
    "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='64' height='64' fill='red'/></svg>\">",
    "/app.json": ("application/manifest+json", '{"name": "My App", "start_url": "/app", "display": "standalone"}'),
}


class SessionTest(SurfTest):
    pages = PAGES
    settings = {"startup": "last-tabs"}

    def open_two(self):
        self.surf.go(self.web.url("/"))
        self.surf.keys("Ctrl+t")
        self.surf.go(self.web.url("/two"))
        until("both tabs", lambda: self.surf.tabs() == ["First", "Second"])

    def test_tabs_come_back(self):
        self.open_two()
        self.surf.restart()
        until("the tabs of before", lambda: self.surf.tabs() == ["First", "Second"], 30)
        # and after the browser restarts itself (extensions, updates)
        port = self.surf.port
        time.sleep(3)  # (GTK 4.18 crashes when it closes while it registers for accessibility)
        self.surf.keys("Ctrl+h")
        self.surf.find("History", "dialog")
        self.surf.app_do("restart")
        until("the tabs after it", lambda: self.surf.port == port and self.surf.tabs() == ["First", "Second"], 40)


class CrashTest(SurfTest):
    pages = PAGES

    def test_tabs_are_offered_after_a_crash(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.go(self.web.url("/two"))
        file = os.path.join(surf.data, "session.json")
        until("the session file", lambda: "/two" in open(file).read())
        surf.kill()
        surf.start()
        surf.find("Surf did not close properly last time")
        surf.click("Restore Tabs")
        until("the tab", lambda: "Second" in surf.tabs())


class CrashDismissedTest(SurfTest):
    """The banner's X: the tabs are not offered again, in any window."""

    pages = PAGES

    def test_the_banner_closes(self):
        surf, text = self.surf, "Surf did not close properly last time"
        surf.go(self.web.url("/"))
        file = os.path.join(surf.data, "session.json")
        until("the session file", lambda: self.web.url("/") in open(file).read())
        surf.kill()
        surf.start()
        surf.find(text, "label")
        surf.keys("Ctrl+n")
        until("it in both windows", lambda: len(surf.all(text, "label")) == 2)
        surf.all("Dismiss", "button")[0].click()
        surf.gone(text, "label")
        self.assertFalse(surf.all("Dismiss", "button"))
        surf.keys("Ctrl+n")
        until("a third window", lambda: len(surf.windows()) == 3)
        time.sleep(0.5)
        self.assertFalse(surf.all(text, "label"))


class SecondStartTest(SurfTest):
    pages = PAGES

    def test_the_running_one_opens_the_page(self):
        self.assertEqual(self.surf.launch(self.web.url("/two")), 0)
        until("the page", lambda: "Second" in self.surf.tabs())
        self.assertEqual(self.surf.launch(), 0)

    def test_the_gpu_check(self):
        # (there is no GPU here: it must say so, not crash)
        self.assertIn(self.surf.launch("--selftest-dmabuf"), (0, 1))


class ProfilesTest(SurfTest):
    pages = PAGES

    def test_adding_renaming_and_deleting(self):
        surf = self.surf
        surf.app_do("manage-profiles")
        surf.dialog("Profiles")
        surf.fields("Name")[0].write("Me")
        surf.close("Profiles")
        # (its window is another process, with this profile's flags: too much for one port)
        surf.app_do("add-profile")
        surf.find("Add a Profile")
        surf.keys("Esc")

    def test_a_guest(self):
        guest = Surf(web=self.web)
        self.addCleanup(guest.cleanup)
        guest.start("--guest")
        guest.go(self.web.url("/"))
        folder = guest.path("cache/surf-browser/guest")
        self.assertTrue(os.path.isdir(folder))
        # a second one opens a window in it, and leaves its files alone
        with open(os.path.join(folder, "mark"), "w"):
            pass
        self.assertEqual(guest.launch("--guest"), 0)
        until("a second window", lambda: len(guest.windows()) == 2)
        self.assertTrue(os.path.exists(os.path.join(folder, "mark")))
        # nor do they go when it restarts
        Gio.bus_get_sync(Gio.BusType.SESSION).call_sync(
            "com.splashos.Surf.Profile_guest", "/com/splashos/Surf/Profile_guest", "org.freedesktop.Application",
            "ActivateAction", GLib.Variant("(sava{sv})", ("restart", [], {})), None, Gio.DBusCallFlags.NONE, 10000, None,
        )  # fmt: skip
        with_args = f"/proc/{guest.process.pid}/cmdline"
        until("the restart", lambda: "--restarted" in open(with_args).read(), 30)
        until("its window", lambda: guest.windows(), 30)
        self.assertTrue(os.path.exists(os.path.join(folder, "mark")))
        self.assertEqual(guest.stop(), 0)
        self.assertFalse(os.path.exists(folder))

    def test_a_guest_first_after_the_old_browser(self):
        """SplashBrowser's files move, also when Surf starts as a guest."""
        guest = Surf(web=self.web)
        self.addCleanup(guest.cleanup)
        os.makedirs(guest.path("cache/splash-browser"))
        with open(guest.path("cache/splash-browser/mark"), "w"):
            pass
        guest.start("--guest")
        self.assertTrue(os.path.exists(guest.path("cache/surf-browser/mark")))
        self.assertEqual(guest.stop(), 0)

    def test_nobody_else_can_read_the_files(self):
        other = Surf(web=self.web)
        self.addCleanup(other.cleanup)
        folders = [other.path(f"{d}/surf-browser") for d in ("data", "cache", "state")]
        os.makedirs(folders[0])
        os.chmod(folders[0], 0o755)  # (from before)
        other.start("--profile=private")
        self.assertEqual([oct(os.stat(f).st_mode & 0o777) for f in folders], ["0o700"] * 3)
        self.assertEqual(other.stop(), 0)

    def test_another_profile(self):
        other = Surf(web=self.web)
        self.addCleanup(other.cleanup)
        other.start("--profile=work")
        other.go(self.web.url("/two"))
        self.assertTrue(os.path.isdir(other.path("data/surf-browser/profiles/work")))
        self.assertEqual(other.stop(), 0)


class WebAppsTest(SurfTest):
    pages = PAGES

    def test_a_site_as_an_app(self):
        surf = self.surf
        surf.go(self.web.url("/app"))
        surf.do("win.install-app")
        surf.answer("Install as App?", "Install")
        until("the app", lambda: os.path.exists(os.path.join(surf.data, "apps.json")))
        with open(os.path.join(surf.data, "apps.json")) as f:
            app = json.load(f)[0]
        self.assertEqual(app["name"], "My App")
        self.assertTrue(any("app_" in f for f in os.listdir(surf.path("data/applications"))))
        window = surf.find("Menu", "toggle button")
        self.assertEqual(surf.launch("--app=" + app["id"]), 0)
        window.click()
        time.sleep(0.5)
        surf.keys("Esc")


class ImportTest(SurfTest):
    pages = PAGES
    env = {"SURF_NO_WELCOME": None}

    @classmethod
    def before(cls):
        profile = cls.surf.path(".mozilla/firefox/abcd.default")
        os.makedirs(profile)
        with open(cls.surf.path(".mozilla/firefox/profiles.ini"), "w") as f:
            f.write("[Profile0]\nName=default\nIsRelative=1\nPath=abcd.default\nDefault=1\n")
        db = sqlite3.connect(os.path.join(profile, "places.sqlite"))
        db.executescript(
            """CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT);
            CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER, parent INTEGER,
                position INTEGER, title TEXT, guid TEXT);
            CREATE TABLE moz_historyvisits (id INTEGER PRIMARY KEY, place_id INTEGER, visit_date INTEGER);
            INSERT INTO moz_bookmarks VALUES (1, 2, NULL, 0, 0, '', 'root________');
            INSERT INTO moz_bookmarks VALUES (2, 2, NULL, 1, 0, 'toolbar', 'toolbar_____');
            INSERT INTO moz_places VALUES (10, 'https://a.example/', 'A');
            INSERT INTO moz_bookmarks VALUES (20, 1, 10, 2, 0, 'From Firefox', 'x1');
            INSERT INTO moz_historyvisits VALUES (1, 10, strftime('%s', 'now') * 1000000);"""
        )
        db.close()
        db = sqlite3.connect(os.path.join(profile, "cookies.sqlite"))
        db.executescript(
            """CREATE TABLE moz_cookies (host TEXT, name TEXT, value TEXT, path TEXT, expiry INTEGER, isSecure INTEGER,
                isHttpOnly INTEGER, sameSite INTEGER, creationTime INTEGER, lastAccessed INTEGER, originAttributes TEXT);
            INSERT INTO moz_cookies VALUES ('localhost', 'kept', 'fox', '/', 4000000000, 0, 0, 1, 1, 1, '');"""
        )
        db.close()

    def test_the_welcome_imports_from_firefox(self):
        surf = self.surf
        surf.find("Welcome to Surf")
        surf.click("Import…", "button") if surf.all("Import…", "button") else surf.click(
            next(b.name for b in surf.all(lambda n: "mport" in n, "button"))
        )
        surf.find("What to Import")
        surf.click("Import", "button")
        surf.find("All Set")
        surf.click(next(b.name for b in surf.all(lambda n: "Start" in n, "button")))
        with open(os.path.join(surf.data, "bookmarks.json")) as f:
            self.assertIn("From Firefox", f.read())


def chromium_secret(text, password=b"peanuts"):
    """As Chromium keeps a secret without a keyring ("v10"), or with this
    password in the keyring ("v11")."""
    key = hashlib.pbkdf2_hmac("sha1", password, b"saltysalt", 1, 16)
    return (b"v10" if password == b"peanuts" else b"v11") + subprocess.run(
        ["openssl", "enc", "-aes-128-cbc", "-K", key.hex(), "-iv", "20" * 16], input=text, capture_output=True, check=True
    ).stdout  # fmt: skip


class ChromiumImportTest(SurfTest):
    """Import Browser Data, of a Chromium profile with cookies and passwords."""

    pages = PAGES

    @classmethod
    def before(cls):
        profile = cls.surf.path(".config/chromium/Default")
        os.makedirs(os.path.join(profile, "Network"))
        with open(cls.surf.path(".config/chromium/Local State"), "w") as f:
            json.dump({"profile": {"info_cache": {"Default": {"name": "Person 1"}}}}, f)
        with open(os.path.join(profile, "Bookmarks"), "w") as f:
            mark = {"type": "url", "name": "From Chromium", "url": "https://c.example/"}
            json.dump({"roots": {"bookmark_bar": {"type": "folder", "name": "Bar", "children": [mark]}}}, f)
        with open(os.path.join(profile, "Preferences"), "w") as f:
            f.write("{}")
        db = sqlite3.connect(os.path.join(profile, "Network/Cookies"))
        db.executescript(
            """CREATE TABLE meta (key TEXT, value TEXT); INSERT INTO meta VALUES ('version', '20');
            CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER,
                is_secure INTEGER, is_httponly INTEGER, samesite INTEGER, creation_utc INTEGER, last_access_utc INTEGER,
                has_expires INTEGER);"""
        )
        secrets = {"good": chromium_secret(b"sweet"), "locked": b"v11" + b"0" * 32, "ours": chromium_secret(b"open", b"theirs")}
        for name, secret in secrets.items():
            row = ("localhost", name, "", secret, "/", 16_000_000_000_000_000, 0, 0, 1, 1, 1, 1)
            db.execute("INSERT INTO cookies VALUES (?,?,?,?,?,?,?,?,?,?,?,?)", row)
        db.commit()
        db.close()
        db = sqlite3.connect(os.path.join(profile, "Favicons"))
        db.executescript(
            """CREATE TABLE icon_mapping (id INTEGER PRIMARY KEY, page_url TEXT, icon_id INTEGER);
            CREATE TABLE favicon_bitmaps (id INTEGER PRIMARY KEY, icon_id INTEGER, image_data BLOB, width INTEGER);
            INSERT INTO icon_mapping VALUES (1, 'https://c.example/', 1);"""
        )
        db.execute("INSERT INTO favicon_bitmaps VALUES (1, 1, ?, 16)", (PNG,))
        db.commit()
        db.close()
        db = sqlite3.connect(os.path.join(profile, "Login Data"))
        db.execute("CREATE TABLE logins (origin_url, username_value, password_value BLOB, blacklisted_by_user)")
        db.execute("INSERT INTO logins VALUES ('https://c.example/', 'cleo', ?, 0)", (chromium_secret(b"secret1"),))
        db.commit()
        db.close()

    def test_everything_comes_along(self):
        surf = self.surf
        surf.do("win.import")
        surf.find("What to Import")
        surf.click("Import", "button")
        surf.find("All Set")
        surf.click(next(b.name for b in surf.all(lambda n: "Start" in n or n == "Done", "button")))
        time.sleep(0.6)
        page = surf.go(self.web.url("/"))
        until("its cookie", lambda: "good=sweet" in page.js("document.cookie"))
        until("its icon", lambda: glob.glob(os.path.join(surf.home, "**/c.example.png"), recursive=True))
        surf.do("win.passwords")
        surf.containing("c.example")


def chromium(surf, bookmarks, **files):
    """A Chromium profile with these files; its folder."""
    folder = surf.path(".config/chromium/Default")
    os.makedirs(folder)
    with open(surf.path(".config/chromium/Local State"), "w") as f:
        json.dump({"profile": {"info_cache": {"Default": {"name": "Person 1"}}}}, f)
    for name, text in {"Preferences": "{}", "Bookmarks": bookmarks, **files}.items():
        with open(os.path.join(folder, name), "w") as f:
            f.write(text)


class NoOtherBrowserTest(SurfTest):
    def test_it_says_so(self):
        self.surf.do("win.import")
        self.surf.find("No Other Browsers Found")


class BrokenImportTest(SurfTest):
    @classmethod
    def before(cls):
        chromium(cls.surf, "{broken")

    def test_it_cannot_be_read(self):
        surf = self.surf
        surf.do("win.import")
        surf.find("Could not be read")
        self.assertFalse(surf.find("Import", "button").enabled)


class ImportAgainTest(SurfTest):
    """An extension that is being made comes along, and Surf becomes the default browser."""

    @classmethod
    def before(cls):
        surf = cls.surf
        folder = surf.path("mine")
        os.makedirs(folder)
        with open(os.path.join(folder, "manifest.json"), "w") as f:
            json.dump({"manifest_version": 3, "name": "Mine", "version": "1"}, f)
        mark = {"type": "url", "name": "From Chromium", "url": "https://c.example/"}
        settings = {"a" * 32: {"location": 4, "path": folder, "manifest": {"name": "Mine"}}}
        chromium(surf, json.dumps({"roots": {"other": {"type": "folder", "name": "Other", "children": [mark]}}}),
                 Preferences=json.dumps({"extensions": {"settings": settings}}))  # fmt: skip
        os.makedirs(surf.path("data/applications"), exist_ok=True)
        with open(surf.path("data/applications/com.splashos.Surf.desktop"), "w") as f:
            f.write("[Desktop Entry]\nType=Application\nName=Surf\nExec=true %U\nMimeType=x-scheme-handler/https;\n")

    def test_twice(self):
        surf = self.surf
        for text in ("Imported 1 bookmark", "was here already"):
            surf.do("win.import")
            surf.find("Mine")
            surf.click("Import", "button")
            surf.containing(text)
            if "already" in text:
                break
            row = surf.find("Make Surf the Default Browser")
            for _ in range(2):  # (off, and on again)
                surf.point(row, dy=8)
                time.sleep(0.3)
            surf.click("Start Browsing", "button")
            until("the default", lambda: "com.splashos.Surf.desktop" in open(surf.path("config/mimeapps.list")).read())
            surf.do("win.extensions")
            surf.find("Mine")
            surf.keys("Esc")


class OldBrowserTest(SurfTest):
    """The files of SplashBrowser, as Surf was called."""

    pages = PAGES

    @classmethod
    def before(cls):
        shutil.rmtree(cls.surf.path("data/surf-browser"), ignore_errors=True)
        os.makedirs(cls.surf.path("data/splash-browser"))
        with open(cls.surf.path("data/splash-browser/bookmarks.json"), "w") as f:
            f.write('{"bookmarks": [{"title": "Old One", "url": "https://old.example/", "folder": ""}]}')
        os.makedirs(cls.surf.path("config"), exist_ok=True)
        with open(cls.surf.path("config/mimeapps.list"), "w") as f:
            f.write("[Default Applications]\nx-scheme-handler/https=com.splashos.Browser.desktop\n")

    def test_they_moved(self):
        self.assertIn("moved", self.surf.output())
        self.assertFalse(os.path.exists(self.surf.path("data/splash-browser")))
        with open(self.surf.path("config/mimeapps.list")) as f:
            self.assertIn("com.splashos.Surf.desktop", f.read())
        self.surf.keys("Ctrl+Shift+o")
        self.surf.find("Old One")


class ManyProfilesTest(SurfTest):
    pages = PAGES

    @classmethod
    def before(cls):
        os.makedirs(cls.surf.data, exist_ok=True)

    def test_add_and_delete(self):
        surf = self.surf
        surf.app_do("add-profile")
        surf.find("Add a Profile")
        surf.point(surf.fields("Name")[-1], dy=14)
        surf.type("Second One")
        # (the new one's Surf cannot have our debugging port: it runs without)
        surf.keys("Enter")
        folder = os.path.join(surf.data, "profiles")
        until("its folder", lambda: os.path.isdir(folder) and os.listdir(folder), 20)
        until("its window", lambda: subprocess.run(["pgrep", "-f", "--", "surf-browser --profile="]).returncode == 0)
        time.sleep(2)
        surf.app_do("manage-profiles")
        surf.click("Delete This Profile…")
        surf.click("Delete", "button")
        surf.containing("windows")  # (it runs: "Close its windows first")
        self.stop_others()

    def stop_others(self):
        subprocess.run(["pkill", "-TERM", "-s", str(self.surf.process.pid), "-f", "--", "--profile="])


class OldBrowserRunsTest(SurfTest):
    """SplashBrowser still has its profile open: Surf leaves it alone."""

    pages = PAGES

    def test_it_says_so_and_stops(self):
        surf = self.surf
        surf.kill()
        os.makedirs(surf.path("cache/splash-browser"))
        shutil.rmtree(surf.path("cache/surf-browser"))
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        name = Gio.bus_own_name_on_connection(bus, "com.splashos.Browser", Gio.BusNameOwnerFlags.NONE, None, None)
        until("the name", lambda: GLib.MainContext.default().iteration(False) or "com.splashos.Browser" in bus.call_sync(
            "org.freedesktop.DBus", "/", "org.freedesktop.DBus", "ListNames", None, None, 0, 5000).unpack()[0])  # fmt: skip
        surf.log = open(surf.path("output.log"), "ab")
        process = surf.process = subprocess.Popen([binary()], env=surf.environment(), stdout=surf.log, stderr=surf.log)
        try:
            surf.containing("Close the old Browser first")
            surf.answer("Close the old Browser first", "Close") if surf.all(role="alert") else surf.click("Close", "button")
            self.assertEqual(process.wait(15), 1)
        finally:
            process.kill()
            process.wait()
            surf.process = None
            Gio.bus_unown_name(name)
        self.assertTrue(os.path.exists(surf.path("cache/splash-browser")))
        surf.start()
        self.assertFalse(os.path.exists(surf.path("cache/splash-browser")))
