"""What the user set for a site, kept in a folder, installed or wants gone."""

import contextlib
import glob
import json
import os
import sqlite3
import time

from surf import SurfTest, own_cef, until
from test_dragging import DraggingTest

PAGES = {
    "/": "<title>First</title><p>one",
    "/two": "<title>Second</title><p>two",
    "/app": "<title>My App</title><link rel=manifest href=/app.json>",
    "/app.json": ("application/manifest+json", '{"name": "My App", "start_url": "/app", "display": "standalone"}'),
}


class SiteSwitchesTest(SurfTest):
    pages = PAGES

    def kept(self):
        """The sites with a switch off, and whether they block ads."""
        found = []
        for file in glob.glob(os.path.join(self.surf.data, "*.db")) + glob.glob(os.path.join(self.surf.data, "*.sqlite")):
            with contextlib.closing(sqlite3.connect(f"file:{file}?mode=ro", uri=True)) as db:
                if db.execute("SELECT 1 FROM sqlite_master WHERE name = 'site_shields'").fetchone():
                    found += db.execute("SELECT site, ads FROM site_shields").fetchall()
        return found

    def settings_of(self, url):
        surf = self.surf
        surf.go(url)
        surf.click(lambda n: n.startswith("Site Settings"), "toggle button")
        time.sleep(0.5)

    def test_a_switch_is_kept(self):
        surf = self.surf
        address = self.web.url("/", host="127.0.0.1")
        self.settings_of(address)
        surf.point(surf.find("Block Ads and Trackers", "label"), dy=20)  # (its place leaves out the padding)
        time.sleep(0.5)
        surf.keys("Esc")
        until("it kept", lambda: self.kept() == [("127.0.0.1", 0)])
        surf.restart()
        self.settings_of(address)
        surf.point(surf.find("Block Ads and Trackers", "label"), dy=20)  # (its place leaves out the padding)
        time.sleep(0.5)
        surf.keys("Esc")
        until("nothing to keep", lambda: self.kept() == [])

    def test_no_web_page(self):
        surf = self.surf
        surf.enter("about:blank")
        time.sleep(1)
        for b in surf.window.all(lambda n: n.startswith("Site Settings"), "toggle button"):
            if b.enabled:
                b.click()
                surf.find("Site settings work on web pages")
                surf.keys("Esc")


class FoldersTest(SurfTest):
    pages = PAGES

    @classmethod
    def before(cls):
        cls.file = os.path.join(cls.surf.data, "bookmarks.json")

    def kept(self):
        with open(self.file) as f:
            return f.read()

    def folder(self, name):
        surf = self.surf
        surf.click("New Folder")
        surf.fields("Name")[-1].write(name)
        surf.click("Save", "button")
        until("the folder", lambda: name in self.kept())

    def test_empty_and_dragged_into(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        surf.click("Done")
        surf.go(self.web.url("/two"))
        surf.keys("Ctrl+d")
        self.folder("Things")
        surf.click("Done")
        surf.do("win.bookmarks-bar")
        time.sleep(1)
        second = json.loads(self.kept())
        folder = surf.find("Things", "toggle button")
        first = next(b for b in surf.all(role="button") if b.name.startswith("First") and b.showing)
        (x, y), (to_x, to_y) = first.spot(), folder.spot()
        DraggingTest.drag(self, x, y, to_x, to_y)
        until("it in the folder", lambda: json.loads(self.kept()) != second)


@own_cef
class InstalledTest(SurfTest):
    pages = PAGES

    def test_again(self):
        """An app that is there already is opened or taken away."""
        surf = self.surf
        surf.go(self.web.url("/app"))
        surf.do("win.install-app")
        surf.answer("Install as App?", "Install")
        folder = surf.path("data/applications")
        until("its file", lambda: os.path.isdir(folder) and os.listdir(folder))
        time.sleep(2)
        browser = next(w for w in surf.windows() if "win.new-tab" in w.actions() and w.all(role="page tab"))
        surf.do("win.install-app", browser)
        surf.answer("Is Installed", "Cancel")
        surf.do("win.install-app", browser)
        surf.answer("Is Installed", "Uninstall")
        until("it to go", lambda: not [f for f in os.listdir(folder) if f.endswith(".desktop")])


@own_cef
class DeleteEverythingTest(SurfTest):
    pages = PAGES

    def press_delete(self):
        """At the end of the dialog."""
        surf = self.surf
        dialog = surf.dialog("Settings")
        time.sleep(0.5)
        surf.input.click(640, 500, 5, 60)  # (the wheel)
        time.sleep(1)
        surf.point(dialog.all("Delete Profile…", "button")[0], dy=10)

    def test_the_profile_goes(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        surf.click("Done")
        file = os.path.join(surf.data, "bookmarks.json")
        until("the bookmark", lambda: "First" in open(file).read())
        surf.do("win.settings")
        self.press_delete()
        surf.answer("Delete Your Profile?", "Cancel")
        self.assertTrue(os.path.exists(file))
        self.press_delete()
        surf.answer("Delete Your Profile?", "Delete and Restart")
        until("it gone", lambda: not os.path.exists(file) or "First" not in open(file).read(), 40)
        until("a new start", lambda: surf.process.poll() is None and [w for w in surf.windows() if "win.new-tab" in w.actions()], 40)
        time.sleep(3)  # (GTK 4.18 crashes when it closes while it registers for accessibility)
