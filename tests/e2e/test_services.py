"""What Surf asks of the desktop's own services and keeps up with outside
itself: the keyring, SplashOS Settings, its processes, printers, app files."""

import glob
import json
import os
import subprocess
import sys
import time

from surf import SurfTest, own_cef, until
from test_keyring import ClosedKeyringTest
from test_profiles import ChromiumImportTest

PAGES = {
    "/": "<title>First</title><p>one",
    "/framed": "<title>Framed</title><button id=b onclick='frames[0].print()'>print</button><iframe src=/inner></iframe>",
    "/inner": "<title>Inner</title><p>only this",
    "/app": "<title>My App</title><link rel=manifest href=/app.json>",
    "/app.json": ("application/manifest+json", '{"name": "My App", "start_url": "/app", "display": "standalone"}'),
}


def keyring(cls):
    fake = os.path.join(os.path.dirname(os.path.realpath(__file__)), "fake_secrets.py")
    cls.keyring = subprocess.Popen([sys.executable, fake], stdin=subprocess.PIPE, text=True)
    cls.addClassCleanup(cls.keyring.wait)
    cls.addClassCleanup(cls.keyring.terminate)
    time.sleep(1)


class KeyringImportTest(ChromiumImportTest):
    """Chromium's password for its cookies is in the keyring, which asks first."""

    env = {"SURF_KEYRING": None}

    @classmethod
    def before(cls):
        super().before()
        keyring(cls)
        print("keep theirs xdg:schema=chrome_libsecret_os_crypt_password_v2", file=cls.keyring.stdin, flush=True)
        time.sleep(0.3)

    def test_everything_comes_along(self):
        super().test_everything_comes_along()
        page = self.surf.page(self.web.url("/"))
        until("the other cookie", lambda: "ours=open" in page.js("document.cookie"))


class DeletedProfileTest(SurfTest):
    """Its passwords in the keyring go too."""

    env = {"SURF_KEYRING": None}
    say = ClosedKeyringTest.say

    @classmethod
    def before(cls):
        keyring(cls)
        os.makedirs(cls.surf.path("data/surf-browser/profiles/work"))
        with open(cls.surf.path("data/surf-browser/profiles.json"), "w") as f:
            json.dump([{"id": None, "name": "Personal"}, {"id": "work", "name": "Work"}], f)

    def profiles(self):
        with open(self.surf.path("data/surf-browser/profiles.json")) as f:
            return [p["name"] for p in json.load(f)]

    def test_renamed_and_deleted(self):
        surf = self.surf
        self.say("keep hunter2 xdg:schema=com.splashos.Surf.Password surf-profile=work")
        surf.app_do("manage-profiles")
        surf.dialog("Profiles")
        field = next(f for f in surf.fields("Name") if f.text == "Work")
        surf.point(field, dy=8)
        surf.keys("Ctrl+a")
        surf.type("Office")
        surf.keys("Enter")
        until("the name", lambda: self.profiles() == ["Personal", "Office"])
        self.say("yes")
        surf.click(lambda n: n.startswith("Delete This Profile"), "button")
        surf.answer("Delete “Office”?", "Cancel") if surf.all(lambda n: "Office" in n, "label") else None
        self.assertTrue(os.path.isdir(surf.path("data/surf-browser/profiles/work")))
        self.say("break")
        surf.click(lambda n: n.startswith("Delete This Profile"), "button")
        surf.click("Delete", "button")
        surf.answer("Could Not Delete the Profile", "Close")
        self.say("mend")
        surf.click(lambda n: n.startswith("Delete This Profile"), "button")
        surf.click("Delete", "button")
        until("it to go", lambda: self.profiles() == ["Personal"])
        self.assertFalse(os.path.isdir(surf.path("data/surf-browser/profiles/work")))


class SplashOSSettingsTest(SurfTest):
    env = {"SURF_OS": "splashos"}

    def test_they_are_not_there(self):
        surf = self.surf
        surf.keys("Ctrl+comma")
        until("the log", lambda: "cannot open SplashOS Settings" in surf.output(), 30)


@own_cef
class ProcessesTest(SurfTest):
    pages = PAGES

    def test_a_process_is_ended(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.do("win.task-manager")
        dialog = surf.dialog("Task Manager")
        row = until("the page", lambda: dialog.all(lambda n: "First" in n, "label"))[0]
        self.assertFalse(surf.find("End Process", "button").enabled)
        time.sleep(1)
        surf.point(row, dy=14)
        until("the button", lambda: surf.find("End Process", "button").enabled)
        time.sleep(1.5)  # (the list is brought up to date with it selected)
        surf.click("End Process", "button")
        until("the log", lambda: "task manager: ending process" in surf.output())
        until("the page to be gone", lambda: "ended:" in surf.output())
        surf.do("win.task-manager")  # (the one there is)
        surf.close("Task Manager")
        surf.go(self.web.url("/inner"))


class FramePrintTest(SurfTest):
    pages = PAGES

    def print(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/framed")), "#b")
        surf.dialog("Print")
        time.sleep(1)
        if not surf.find("Print", "button").enabled:  # (the next time it is chosen already)
            surf.point(surf.find("Print to File", "table cell"), dy=-12)
        time.sleep(0.5)
        surf.click("Print", "button")

    def test_a_frame_to_a_file(self):
        surf = self.surf
        self.print()
        until("the log", lambda: "printed a page" in surf.output(), 30)
        file = glob.glob(os.path.join(surf.home, "**/*.pdf"), recursive=True)[0]
        self.assertEqual(os.path.basename(file), "Framed.pdf")
        with open(file, "rb") as f:
            self.assertEqual(f.read(4), b"%PDF")
        # what is there now cannot be written over
        os.remove(file)
        os.mkdir(file)
        self.print()
        surf.click("Replace", "button")
        surf.answer("Could Not Print", "Close")


@own_cef
class AppFilesTest(SurfTest):
    """An app's file on the desktop follows Surf; without it the app is gone."""

    pages = PAGES

    def test_moved_and_deleted(self):
        surf = self.surf
        surf.go(self.web.url("/app"))
        surf.do("win.install-app")
        surf.answer("Install as App?", "Install")
        file = until("its file", lambda: glob.glob(surf.path("data/applications/*app_*.desktop")))[0]
        with open(file) as f:
            text = f.read()
        now = next(line for line in text.splitlines() if line.startswith("Exec="))
        with open(file, "w") as f:
            f.write(text.replace(now, "Exec=/old/place/surf --app=x").replace("Name=My App", "Name=Mine"))
        time.sleep(1)
        surf.restart()
        with open(file) as f:
            self.assertEqual(f.read(), text.replace("Name=My App", "Name=Mine"))
        os.remove(file)
        surf.restart()
        with open(os.path.join(surf.data, "apps.json")) as f:
            self.assertEqual(json.load(f), [])
