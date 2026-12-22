"""What is heard: before and after Surf restarts, and in tabs that come back."""

import io
import math
import shutil
import struct
import time
import unittest
import wave

from sound import Sound
from surf import SurfTest, until


def tone(seconds=8, rate=22050):
    data = io.BytesIO()
    with wave.open(data, "wb") as w:
        w.setparams((1, 2, rate, 0, "NONE", None))
        w.writeframes(b"".join(struct.pack("<h", int(12000 * math.sin(i * 0.125))) for i in range(rate * seconds)))
    return data.getvalue()


# (a player that mutes itself when it may not play: many do)
PLAYER = """<title>Player</title><button id=b>play</button><audio id=a src=/tone.wav loop></audio><script>
said = [];
onload = () => a.play().then(() => said.push('plays'), e => {
  said.push(e.name);
  if (e.name === 'NotAllowedError') { a.muted = true; a.play().catch(() => {}); }
});
b.onclick = () => a.paused ? a.play() : a.pause();
</script>"""


@unittest.skipUnless(all(map(shutil.which, ("pipewire", "wireplumber", "pipewire-pulse", "parec"))), "needs PipeWire")
class SoundTest(SurfTest):
    flags = "autoplay-policy=no-user-gesture-required"  # (as for a site the user often listens to)
    pages = {
        "/": "<title>First</title><button id=b onclick='a.play()'>play</button><audio id=a src=/tone.wav loop></audio>",
        "/player": PLAYER,
        "/auto": "<title>Auto</title><button id=b>b</button><audio id=a src=/tone.wav loop autoplay controls></audio>",
        "/framed": "<title>Framed</title><button id=b onclick='f.contentWindow.postMessage(1, `*`)'>play</button>"
        "<iframe id=f src='//other.test/inner'></iframe>",
        "/inner": "<audio id=a src=/tone.wav loop autoplay></audio><script>onmessage = () => a.play()</script>",
        "/tone.wav": ("audio/wav", tone()),
    }

    @classmethod
    def before(cls):
        cls.sound = Sound()
        cls.addClassCleanup(cls.sound.stop)
        cls.surf.extra["PULSE_SERVER"] = cls.sound.server
        cls.surf.set(startup="session")

    def heard(self, what):
        until(what, self.sound.heard, 10)

    def silent(self):
        time.sleep(1.5)
        self.assertLess(self.sound.loudest(1.5), 100)

    def again(self, path):
        """Surf restarts itself; the page as it came back."""
        time.sleep(3)  # (GTK 4.18: see ProfilesTest)
        self.surf.app_do("restart")
        time.sleep(3)
        return self.surf.page(self.web.url(path))

    def test_1_after_a_restart(self):
        page = self.surf.go(self.web.url("/"))
        self.surf.press(page, "#b")
        self.heard("the sound")
        # (the speaker on the tab)
        x, y = self.surf.find("Mute Tab", "button").spot()
        self.surf.input.click(x + 15, y + 15)  # (its place leaves out the padding)
        until("silence", lambda: self.sound.loudest(1.5) < 100, 15)
        self.surf.find("Unmute Tab", "button")
        self.surf.input.click(x + 15, y + 15)
        self.heard("it again")
        page = self.again("/")
        self.silent()
        self.surf.press(page, "#b")
        self.heard("the sound after the restart")

    def test_2_a_player_waits_and_is_not_muted(self):
        surf = self.surf
        page = surf.go(self.web.url("/player"))
        self.heard("a page that plays by itself")
        page = self.again("/player")
        self.silent()
        self.assertEqual(page.js("[a.paused, a.muted, said]"), [True, False, ["AbortError"]])
        surf.press(page, "#b")
        self.heard("it, once asked for")

    def test_3_reopened_and_gone_from(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/auto"))
        self.heard("a page that plays by itself")
        surf.keys("Ctrl+w")
        until("one tab", lambda: surf.tabs() == ["First"])
        surf.keys("Ctrl+Shift+t")
        page = surf.page(self.web.url("/auto"))
        self.silent()
        self.assertTrue(page.js("a.paused"))
        # a reload is asked for, and so is another page
        surf.keys("F5")
        self.heard("it after a reload")
        surf.keys("Ctrl+w")
        until("one tab", lambda: surf.tabs() == ["First"])
        surf.keys("Ctrl+Shift+t")
        surf.page(self.web.url("/auto"))
        self.silent()
        surf.go(self.web.url("/player"))
        self.heard("the next page")
        surf.keys("Ctrl+w")
        until("one tab", lambda: surf.tabs() == ["First"])

    def test_4_in_a_frame_of_another_site(self):
        surf = self.surf
        surf.go(self.web.url("/framed"))
        self.heard("the frame")
        page = self.again("/framed")
        self.silent()
        # the click is beside the frame
        surf.press(page, "#b")
        self.heard("the frame, once asked for")
