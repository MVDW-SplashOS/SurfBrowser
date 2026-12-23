"""Downloads that take a while: paused, stopped, broken, carried on."""

import os
import re
import shutil
import subprocess
import sys
import time
import unittest

from surf import SurfTest, until
from test_pages import PNG

DATA = bytes(range(256)) * 4096  # 1 MB


def slow(request):
    """DATA in small pieces, from where it is asked."""
    start = int((re.match(r"bytes=(\d+)-", request.headers.get("range") or "") or [0, 0])[1])
    request.send_response(206 if start else 200)
    request.send_header("content-type", "application/octet-stream")
    request.send_header("content-length", str(len(DATA) - start))
    request.send_header("accept-ranges", "bytes")
    request.send_header("etag", '"same"')
    if start:
        request.send_header("content-range", f"bytes {start}-{len(DATA) - 1}/{len(DATA)}")
    request.end_headers()
    for i in range(start, len(DATA), 16384):
        try:
            request.wfile.write(DATA[i : i + 16384])
        except OSError:
            return None
        time.sleep(0.05 if request.path.endswith("quick") else 0.12)
    return None


def broken(request, kind="application/octet-stream"):
    request.send_response(200)
    request.send_header("content-type", kind)
    request.send_header("content-length", "100000")
    request.end_headers()
    request.wfile.write(b"x" * 100)
    request.close_connection = True


def broken_torrent(request):
    broken(request, "application/x-bittorrent")


PAGES = {
    "/": "<title>Files</title><a id=a href=/slow.bin download>slow</a><br><a id=b href=/broken.bin download>broken</a>"
    "<br><a id=c href=/cancel.bin download>cancel</a><br><a id=d href=/small.txt>small</a>",
    "/small.txt": (200, {"content-disposition": "attachment"}, ("text/plain", b"small")), "/a%20picture.png": ("image/png", PNG),
    "/slow.bin": slow, "/cancel.bin": slow, "/broken.bin": broken,
}  # fmt: skip


class LongDownloadsTest(SurfTest):
    pages = PAGES

    def file(self, name):
        found = [os.path.join(d, f) for d, _, fs in os.walk(self.surf.home) for f in fs if f == name]
        return found[0] if found else None

    def test_one_that_is_cancelled_and_one_that_breaks(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#c")
        surf.do("win.downloads")
        surf.click("Cancel", "button")
        surf.containing("Cancelled")
        surf.click("Remove from List", "button")
        surf.close("Downloads")
        time.sleep(0.6)
        page.js("document.querySelector('#b').click()")
        surf.click("Allow", "button")  # ("Download multiple files")
        surf.do("win.downloads")
        surf.containing("broken.bin")
        surf.click("Clear List", "button")
        surf.close("Downloads")


class PausedDownloadTest(LongDownloadsTest):
    test_one_that_is_cancelled_and_one_that_breaks = None

    def test_pause_and_resume(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#a")
        surf.do("win.downloads")
        surf.click("Pause", "button")
        surf.click("Resume", "button")
        until("the file", lambda: (f := self.file("slow.bin")) and open(f, "rb").read() == DATA, 30)
        surf.close("Downloads")


class ContinuedDownloadTest(SurfTest):
    """A download goes on after Surf was closed."""

    pages = PAGES

    def test_after_a_restart(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#a")
        surf.do("win.downloads")
        surf.containing("slow.bin")
        time.sleep(1.5)
        surf.kill()
        surf.start()
        surf.do("win.downloads")
        surf.click(lambda n: n in ("Resume", "Try Again"), "button")
        surf.click("Pause", "button")
        surf.click("Resume", "button")
        until(
            "all of it",
            lambda: any(
                os.path.getsize(os.path.join(d, f)) == len(DATA)
                for d, _, fs in os.walk(surf.home) for f in fs if f.startswith("slow")
            ),
            40,
        )  # fmt: skip
        surf.gone("Pause", "button")
        surf.close("Downloads")


class CarriedOnTest(SurfTest):
    """What can have happened to a file between two starts of Surf."""

    pages = {"/": "<title>Files</title><a id=a href=/f.bin download>file</a>"}

    def setUp(self):
        """A download that Surf's end cut off; its list open after the next start."""
        self.web.pages["/f.bin"] = slow
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#a")
        self.file = until("the part", self.part)
        time.sleep(1.5)
        surf.kill()

    def part(self):
        """(not the copy that is kept of it)"""
        for d, _, fs in os.walk(self.surf.home):
            for f in fs:
                if f.startswith("f") and ".bin" in f and os.path.getsize(os.path.join(d, f)):
                    return os.path.join(d, f)
        return None

    def go_on(self):
        self.surf.start()
        self.surf.do("win.downloads")
        self.surf.click(lambda n: n in ("Resume", "Try Again"), "button")

    def tearDown(self):
        """The next one finds a new profile."""
        self.surf.kill()
        shutil.rmtree(self.surf.data)
        os.remove(self.file) if os.path.exists(self.file) else None
        self.surf.start()

    def whole(self, data):
        def there():
            return any(
                open(os.path.join(d, f), "rb").read() == data
                for d, _, fs in os.walk(self.surf.home) for f in fs if ".bin" in f and f.startswith("f")
            )  # fmt: skip

        until("the whole file", there, 30)
        # and the list says so
        self.surf.gone(lambda n: n in ("Pause", "Cancel", "Resume", "Try Again"), "button")

    def test_the_server_sends_all_of_it(self):
        self.web.pages["/f.bin"] = ("application/octet-stream", DATA)
        self.go_on()
        self.whole(DATA)

    def test_another_file_now(self):
        new = b"new" * 1000

        def changed(request):
            if request.headers.get("range"):
                return 206, {"content-range": f"bytes 5-9/{len(new)}"}, ("application/octet-stream", b"wrong")
            return "application/octet-stream", new

        self.web.pages["/f.bin"] = changed
        self.go_on()
        self.whole(new)

    def test_it_changes_all_the_time(self):
        self.web.pages["/f.bin"] = lambda r: (206, {"content-range": "bytes 5-9/10"}, ("application/octet-stream", b"wrong"))
        self.go_on()
        self.surf.containing("The file changed on the server")

    def test_the_server_has_it_no_more(self):
        self.web.pages["/f.bin"] = lambda r: (404, {}, ("text/plain", b"gone"))
        self.go_on()
        self.surf.containing("404")

    def test_all_of_it_was_there(self):
        with open(self.file, "wb") as f:
            f.write(DATA)
        self.web.pages["/f.bin"] = lambda r: (416, {"content-range": f"bytes */{len(DATA)}"}, ("text/plain", b""))
        self.go_on()
        self.surf.gone(lambda n: n in ("Resume", "Try Again"), "button")
        self.whole(DATA)

    def test_the_connection_breaks(self):
        def breaks(request):
            request.send_response(200)
            request.send_header("content-length", "100000")
            request.end_headers()
            request.wfile.write(b"x" * 100)
            request.close_connection = True

        self.web.pages["/f.bin"] = breaks
        self.go_on()
        self.surf.containing("The connection was lost")

    @unittest.skipIf(os.geteuid() == 0, "root writes to every file")
    def test_it_cannot_be_written(self):
        """(it said "done", and had nothing)"""
        os.chmod(self.file, 0o444)
        self.go_on()
        self.surf.containing("The file cannot be written")

    def test_cancelled(self):
        self.go_on()
        self.surf.click("Cancel", "button")
        self.surf.containing("Cancelled")
        until("the part gone", lambda: not os.path.exists(self.file))


class SplashOSDownloadsTest(SurfTest):
    """On SplashOS its Downloads app keeps the list (here: fake_downloads.py)."""

    pages = {**PAGES, "/x.torrent": ("application/x-bittorrent", b"d4:infod4:name1:xee"), "/broken.torrent": broken_torrent}
    env = {"SURF_OS": "splashos"}

    @classmethod
    def before(cls):
        cls.folder, cls.log = cls.surf.path("Theirs"), cls.surf.path("downloads.log")
        os.makedirs(cls.folder)
        here = os.path.dirname(os.path.realpath(__file__))
        cls.service = subprocess.Popen(
            [sys.executable, os.path.join(here, "fake_downloads.py"), cls.folder, cls.log],
            stdin=subprocess.PIPE, text=True, bufsize=1,
        )  # fmt: skip
        cls.addClassCleanup(cls.service.wait)
        cls.addClassCleanup(cls.service.terminate)
        until("the service", lambda: "ready" in open(cls.log).read())

    def told(self):
        with open(self.log) as f:
            return f.read()

    def test_a_download(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#a")
        until("the job", lambda: "Track" in self.told() and "Progress" in self.told())
        print("Pause", file=self.service.stdin)
        until("the pause", lambda: "paused" in self.told().lower())
        print("Resume", self.web.url("/slow.bin"), self.folder + "/slow.bin", len(DATA), file=self.service.stdin)
        file = os.path.join(self.folder, "slow.bin")
        until("the file", lambda: os.path.exists(file) and os.path.getsize(file) == len(DATA), 30)
        surf.do("win.downloads")
        until("the app", lambda: "Show" in self.told())

    def test_a_torrent(self):
        self.surf.enter(self.web.url("/x.torrent"))
        until("it there", lambda: "Open" in self.told(), 15)

    def test_a_magnet_link(self):
        page = self.surf.go(self.web.url("/"))
        page.js("location = 'magnet:?xt=urn:btih:abc'; 0")
        until("it there", lambda: "magnet:?xt=urn:btih:abc" in self.told())

    def say(self, line):
        count = self.told().count("ok\n")
        print(line, file=self.service.stdin)
        until("the answer to change", lambda: self.told().count("ok\n") > count)

    def save(self, name):
        """Ctrl+S, under this name; what the dialog proposed."""
        surf = self.surf
        surf.keys("Ctrl+s")
        surf.find("Save", "dialog")
        field = surf.fields("Name:")[0]
        proposed = field.text
        field.write(os.path.join(self.folder, name))
        surf.click("Save", "button")
        surf.gone("Save", "dialog")
        return proposed

    def test_saving_what_downloads_finds(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        for kind, extension, wanted in (
            ("video", "mp4", "Fetch " + self.web.url("/") + " video " + self.folder + "/v.mp4"),
            ("audio", "mp3", "Fetch " + self.web.url("/") + " audio " + self.folder + "/v.mp3"),
        ):
            with self.subTest(kind):
                self.say(f"Detect {kind} {extension}")
                self.save("v." + extension)
                until("it to be fetched", lambda w=wanted: w in self.told())
        for kind, extension, start in (("page", "mhtml", b"From:"), ("page-html", "html", b"<")):
            with self.subTest(kind):
                self.say(f"Detect {kind} {extension}")
                self.save("p." + extension)
                file = os.path.join(self.folder, "p." + extension)
                until("the page", lambda f=file: open(f, "rb").read().startswith(start))
                until("the job", lambda f=file: f"{f}" in self.told())

    def test_saving_a_file_and_nothing_found(self):
        surf = self.surf
        surf.go(self.web.url("/a%20picture.png"))
        self.say("Detect file png")
        self.save("a.png")
        file = os.path.join(self.folder, "a.png")
        until("the file", lambda: os.path.getsize(file) == len(PNG))
        # (the page itself then)
        self.say("Detect")
        self.save("b.png")
        until("the other", lambda: os.path.getsize(os.path.join(self.folder, "b.png")) == len(PNG))

    def test_v_carried_on_there(self):
        """A download Surf no longer knows, and requests it cannot follow."""
        surf = self.surf
        surf.restart()
        time.sleep(1)
        file = os.path.join(self.folder, "small2.txt")
        for path in ("not/absolute", file):
            print("Resume", self.web.url("/small.txt"), path, 5, file=self.service.stdin)
            time.sleep(0.5)
        until("the file", lambda: os.path.getsize(file) == 5)
        for word in ("Pause", "Cancel"):  # (it is done)
            print(word, file=self.service.stdin)
            time.sleep(0.5)

    def test_w_what_cannot_be_done(self):
        surf = self.surf
        surf.enter(self.web.url("/broken.torrent"))
        until("the log", lambda: "the torrent file: Failed" in surf.output())
        surf.go(self.web.url("/"))
        self.say("Detect page mhtml")
        self.save("/proc/p.mhtml")  # (root, as in CI, can write in any other folder)
        until("the log", lambda: "cannot save" in surf.output())

    def test_x_cancelled_there(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#c")
        until("its job", lambda: "/cancel.bin" in self.told())
        time.sleep(0.5)
        print("Cancel", file=self.service.stdin)
        until("the end", lambda: "cancelled" in self.told())

    def test_y_asked_where(self):
        surf = self.surf
        print("Ask", file=self.service.stdin)
        time.sleep(0.3)
        page = surf.go(self.web.url("/"))
        for button in ("Cancel", "Save"):
            surf.press(page, "#d")
            surf.find("Save File", "dialog")
            surf.fields("Name:")[0].write(os.path.join(self.folder, "chosen.txt"))
            surf.click(button, "button")
            # (GTK crashes when it is asked about the dialog just as that goes)
            time.sleep(1.5)
            surf.gone("Save File", "dialog")
            self.assertEqual(os.path.exists(os.path.join(self.folder, "chosen.txt")), button == "Save")

    def test_z_downloads_is_gone(self):
        """Files go to the folder for downloads then."""
        surf = self.surf
        self.service.terminate()
        self.service.wait()
        surf.go(self.web.url("/"))
        surf.do("win.downloads")
        surf.enter(self.web.url("/x.torrent"))
        until("the torrent", lambda: any(f.endswith(".torrent") for d, _, fs in os.walk(surf.home) if "cache" not in d for f in fs))
        surf.press(surf.go(self.web.url("/")), "#d")
        until("the file", lambda: any(f == "small.txt" for _, _, fs in os.walk(surf.home) for f in fs))


class SavedFilesTest(SurfTest):
    """The same without SplashOS: asked where, and a file saved with Ctrl+S."""

    pages = PAGES

    @classmethod
    def before(cls):
        cls.surf.set(download_ask=True)

    def test_asked_where(self):
        surf = self.surf
        surf.press(surf.go(self.web.url("/")), "#d")
        surf.find("Save File", "dialog")
        surf.fields("Name:")[0].write(surf.path("chosen.txt"))
        surf.click("Save", "button")
        until("the file", lambda: os.path.getsize(surf.path("chosen.txt")) == 5)

    def test_a_picture(self):
        surf = self.surf
        surf.go(self.web.url("/a%20picture.png"))
        surf.keys("Ctrl+s")
        surf.find("Save", "dialog")
        surf.fields("Name:")[0].write(surf.path("a.png"))
        surf.click("Save", "button")
        until("the file", lambda: os.path.getsize(surf.path("a.png")) == len(PNG))

    def test_opened(self):
        """With an app of the tests' own."""
        surf = self.surf
        apps, seen = surf.path("data/applications"), surf.path("opened")
        os.makedirs(apps, exist_ok=True)
        with open(os.path.join(apps, "opener.desktop"), "w") as f:
            f.write(f"[Desktop Entry]\nType=Application\nName=Opener\nExec=sh -c 'echo \"$1\" >> {seen}' sh %f\n"
                    "MimeType=text/plain;inode/directory;\n")  # fmt: skip
        with open(os.path.join(apps, "mimeapps.list"), "w") as f:
            f.write("[Default Applications]\ntext/plain=opener.desktop\ninode/directory=opener.desktop\n")
        surf.press(surf.go(self.web.url("/")), "#d")
        surf.fields("Name:")[0].write(surf.path("open.txt"))
        surf.click("Save", "button")
        until("the file", lambda: os.path.exists(surf.path("open.txt")))
        surf.do("win.downloads")
        dialog = surf.dialog("Downloads")
        time.sleep(1)
        surf.point(dialog.all(lambda n: "open.txt" in n, "list item")[0])
        until("it opened", lambda: "open.txt" in open(seen).read())
        surf.click("Open Downloads Folder", "button")
        until("the folder", lambda: "Downloads" in open(seen).read())
        surf.close("Downloads")

    def test_nothing_to_save(self):
        surf = self.surf
        surf.keys("Ctrl+t")
        surf.keys("Ctrl+s")
        time.sleep(1)
        self.assertFalse(surf.all("Save", "dialog"))
        surf.keys("Ctrl+w")
