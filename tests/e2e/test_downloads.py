"""Downloads that take a while: paused, stopped, broken, carried on."""

import os
import re
import subprocess
import sys
import time

from surf import SurfTest, until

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


def broken(request):
    request.send_response(200)
    request.send_header("content-type", "application/octet-stream")
    request.send_header("content-length", "100000")
    request.end_headers()
    request.wfile.write(b"x" * 100)
    request.close_connection = True


PAGES = {
    "/": "<title>Files</title><a id=a href=/slow.bin download>slow</a><br><a id=b href=/broken.bin download>broken</a>"
    "<br><a id=c href=/cancel.bin download>cancel</a>",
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
        surf.close("Downloads")


class SplashOSDownloadsTest(SurfTest):
    """On SplashOS its Downloads app keeps the list (here: fake_downloads.py)."""

    pages = {**PAGES, "/x.torrent": ("application/x-bittorrent", b"d4:infod4:name1:xee")}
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
