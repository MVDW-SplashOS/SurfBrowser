"""In a Wayland session, trying GPU frames (there is only software GL, so the
engine goes back to CPU frames by itself)."""

import os
import subprocess
import time

from surf import SurfTest, binary, until


class Wayland(SurfTest):
    wayland = True
    env = {"SURF_FRAMES": "dmabuf", "RUST_LOG": "info,surf_engine=debug"}
    pages = {
        "/": "<title>Moving</title><style>@keyframes a{to{margin-left:300px}}p{animation:a 1s infinite}</style><p>text",
        "/slow": lambda request: time.sleep(8) or "<title>Slow</title>",
    }

    def open(self, path):
        assert self.surf.launch(self.web.url(path)) == 0

    def warned(self):
        return bool(self.surf.all("Restart", "button"))

    def marker(self):
        return os.path.exists(self.surf.path("cache/surf-browser/gpu-frames-failed"))


class GpuFramesTest(Wayland):
    def test_pages_are_drawn(self):
        self.open("/")
        until("it", lambda: "Moving" in self.surf.tabs())
        time.sleep(3)
        self.assertFalse(self.warned())
        # a site that takes its time is not the graphics card's fault
        self.open("/slow")
        until("it", lambda: "Slow" in self.surf.tabs(), 30)
        self.assertFalse(self.warned())
        self.assertFalse(self.marker())


class SlowStartTest(Wayland):
    """The first page is the slow one: nothing has been drawn before."""

    @classmethod
    def setUpClass(cls):
        cls.settings = {"start-page": "about:blank"}
        super().setUpClass()

    def test_no_warning(self):
        self.open("/slow")
        for _ in range(20):
            self.assertFalse(self.warned())
            time.sleep(0.5)
        self.assertFalse(self.marker())


class NoGpuFramesTest(Wayland):
    """No frames at all: a warning, which goes once they do come."""

    env = {**Wayland.env, "SURF_TEST_NO_FRAMES": "1"}

    def test_no_warning_beside_a_page_that_shows(self):
        self.open("/")
        until("the failure", lambda: "GPU frames do not work" in self.surf.output(), 30)
        until("no warning", lambda: not self.warned())


class SelfTest(Wayland):
    """The way a frame of the graphics card goes, checked pixel by pixel."""

    def test_it_passes(self):
        if not os.access("/dev/udmabuf", os.W_OK):
            self.skipTest("needs /dev/udmabuf")
        env = self.surf.environment()
        said = subprocess.run([binary(), "--selftest-dmabuf"], env=env, capture_output=True, text=True, timeout=60)
        if "missing EGL_EXT_image_dma_buf_import" in said.stdout:
            self.skipTest("the graphics driver has no dmabufs")
        self.assertEqual(said.returncode, 0, said.stdout + said.stderr)
        self.assertEqual(said.stdout.count("PASS"), 4, said.stdout)

    def test_without_a_display(self):
        env = {**self.surf.environment(), "WAYLAND_DISPLAY": "none", "DISPLAY": ""}
        said = subprocess.run([binary(), "--selftest-dmabuf"], env=env, capture_output=True, text=True, timeout=60)
        self.assertEqual(said.returncode, 1)
        self.assertIn("no display", said.stdout)
