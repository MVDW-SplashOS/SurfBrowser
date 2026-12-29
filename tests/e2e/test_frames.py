"""A site's frame inside a page that stops drawing (its process is busy, or
stands still) holds nothing up but itself. Surf asks for each frame, and
Chromium's compositor waited for every process in the page before it took the
next request, so the whole page stood still. In that mode the GPU process also
ended when a display finished a frame twice meanwhile (not seen to happen in
these tests; they check that it lives on)."""

import contextlib
import os
import signal
import time

from surf import SurfTest, own_cef, until
from test_gpu_process import children, gpu_process

COUNTS = """<script>
let n = 0;
(function frame() { n++; %s; requestAnimationFrame(frame) })();
</script>"""
INNER = (
    "<!doctype html><title>Inner</title><p id=n></p><script>"
    "onmessage = e => { const t = performance.now(); while (performance.now() - t < e.data); }</script>" + COUNTS % "document.getElementById('n').textContent = n; parent.postMessage(n, '*')"
)
OUTER = (
    "<!doctype html><title>Outer</title><p id=n></p><iframe src='%s'></iframe><script>let inner = 0; onmessage = e => inner = e.data</script>"
    + COUNTS % "document.getElementById('n').textContent = n"
)


def cpu_time(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])
    except OSError:
        return 0


@own_cef
class StuckFrameTest(SurfTest):
    def setUp(self):
        super().setUp()
        self.web.pages["/inner"] = INNER
        # (another site, so another process)
        self.web.pages["/outer"] = OUTER % self.web.url("/inner", "127.0.0.1")
        renderers = lambda: {p for p, args in children(self.surf) if "--type=zygote" in args and "--no-zygote-sandbox" not in args}  # noqa: E731
        self.page = self.surf.go(self.web.url("/outer"))
        until("the frame inside", lambda: self.page.js("inner") > 5)
        # (its process: the one that works when told to)
        before = {p: cpu_time(p) for p in renderers()}
        self.page.js("frames[0].postMessage(1000, '*')")
        time.sleep(1.2)
        self.inner = max(before, key=lambda p: cpu_time(p) - before[p])
        self.gpu = gpu_process(self.surf)
        self.assertNotIn(self.inner, (None, self.gpu))

    def tearDown(self):
        # (it stands still, or is busy: the next test has one of its own)
        with contextlib.suppress(ProcessLookupError):
            os.kill(self.inner, signal.SIGKILL)
        super().tearDown()

    def advances(self, what="n", frames=10):
        before = self.page.js(what)
        time.sleep(0.5)
        return self.page.js(what) > before + frames

    def stop_inner(self):
        os.kill(self.inner, signal.SIGSTOP)
        time.sleep(0.5)
        self.assertFalse(self.advances("inner", 0), "another process than the frame's was stopped")

    def resize(self):
        window = self.surf.input.windows()[-1]
        for w, h in ((900, 700), (1200, 850), (700, 600), (1280, 900)) * 3:
            self.surf.input.place(window, 0, 0, w, h)
            time.sleep(0.15)

    def fine(self):
        """The page draws and answers, and no process went down."""
        self.assertEqual(gpu_process(self.surf), self.gpu, "the GPU process ended")
        until("the page's frames", self.advances, 5)
        self.assertNotIn("does not answer", self.surf.output())

    def test_the_page_is_drawn(self):
        self.stop_inner()
        self.fine()
        os.kill(self.inner, signal.SIGCONT)
        until("the frame inside again", lambda: self.advances("inner"))

    def test_a_new_size(self):
        self.stop_inner()
        self.resize()
        self.fine()
        until("the page's new size", lambda: self.page.js("innerWidth") > 1000, 5)
        os.kill(self.inner, signal.SIGCONT)
        until("the frame inside again", lambda: self.advances("inner"))
        self.fine()

    def test_a_frame_in_an_endless_loop(self):
        self.page.js("frames[0].postMessage(Infinity, '*')")
        time.sleep(0.5)
        self.resize()
        self.fine()

    def test_another_tab_and_back(self):
        self.stop_inner()
        self.surf.input.keys("Ctrl+t")
        time.sleep(1)
        self.surf.input.keys("Ctrl+w")
        self.fine()

    def test_the_frame_ends(self):
        self.stop_inner()
        os.kill(self.inner, signal.SIGKILL)
        self.fine()
        self.resize()
        self.fine()
