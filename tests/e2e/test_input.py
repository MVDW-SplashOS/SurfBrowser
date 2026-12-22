"""Fingers: touches, pinches, swipes to the last page and flings."""

import json
import os
import subprocess
import sys
import time

from gi.repository import GLib
from surf import SurfTest, own_cef, until

LONG = "<div style='height:6000px;background:linear-gradient(red,blue)'></div>"
VIEW = "<meta name=viewport content='width=device-width'>"
PAGES = {
    "/": VIEW + "<title>Touch</title><button id=b style='width:200px;height:80px'>b</button>"
    "<script>window.seen = []; for (const t of ['touchstart','touchmove','touchend','click'])"
    " document.addEventListener(t, e => seen.push(t), {passive: true})</script>" + LONG,
    "/two": "<title>Two</title>two",
    "/own": "<title>Own</title><script>window.wheels = 0; addEventListener('wheel', e => {"
    " if (e.ctrlKey) { wheels++; e.preventDefault(); } }, {passive: false})</script>own",
}


class FingersTest(SurfTest):
    pages = PAGES
    env = {"SURF_TEST_MESSAGES": "1"}

    def send(self, **message):
        for browser in range(1, 5):  # (whichever the tab is)
            text = json.dumps({"type": "test_input", "browser": browser, **message})
            self.surf.app_do("test-message", GLib.Variant("s", text))
        time.sleep(0.03)

    def touch(self, phase, x, y, id=0):
        self.send(kind="touch", phase=phase, x=x, y=y, id=id)

    def pinch(self, scales):
        self.send(kind="pinch", phase="begin", scale=1, x=300, y=200)
        for scale in scales:
            self.send(kind="pinch", phase="update", scale=scale, x=300, y=200)
        self.send(kind="pinch", phase="end", scale=scales[-1], x=300, y=200)

    def swipe(self, dx, steps=12, back=0):
        self.send(kind="scroll", phase="begin")
        for step in range(steps + back):
            self.send(kind="scroll", phase="update", x=300, y=200, dx=dx if step < steps else -dx, dy=0)
            time.sleep(0.03)
        self.send(kind="scroll", phase="end")

    def test_a_tap_and_a_drag(self):
        page = self.surf.go(self.web.url("/"))
        time.sleep(0.5)
        self.touch("begin", 60, 40)
        time.sleep(0.05)
        self.touch("end", 60, 40)
        until("the tap", lambda: page.js("seen.join()") == "touchstart,touchend,click")
        self.touch("begin", 300, 400)
        for y in range(380, 90, -20):
            self.touch("update", 300, y)
        self.touch("end", 300, 100)
        until("the scroll", lambda: page.js("scrollY") > 150)

    def test_pinches(self):
        page = self.surf.go(self.web.url("/"))
        time.sleep(0.5)
        self.touch("begin", 250, 200, 0)
        self.touch("begin", 350, 200, 1)
        for d in range(10, 130, 10):
            self.touch("update", 250 - d, 200, 0)
            self.touch("update", 350 + d, 200, 1)
        self.touch("end", 130, 200, 0)
        self.touch("end", 470, 200, 1)
        until("the page larger", lambda: page.js("visualViewport.scale") > 1.5)
        page = self.surf.go(self.web.url("/two"))
        self.pinch([1.2, 1.5, 2.0])
        until("larger by the touchpad", lambda: page.js("visualViewport.scale") > 1.5)
        self.pinch([0.8, 0.5, 0.2])
        until("small again", lambda: page.js("visualViewport.scale") == 1)
        # a map: the page's own
        page = self.surf.go(self.web.url("/own"))
        self.pinch([1.2, 1.5, 2.0])
        until("the page to hear of it", lambda: page.js("wheels") > 0)
        self.assertEqual(page.js("visualViewport.scale"), 1)

    def test_a_fling(self):
        page = self.surf.go(self.web.url("/"))
        time.sleep(0.5)
        self.send(kind="scroll", phase="begin")
        self.send(kind="scroll", phase="update", x=300, y=200, dx=0, dy=40)
        self.send(kind="scroll", phase="end")
        until("the scroll", lambda: page.js("scrollY") > 0)
        self.send(kind="fling", dx=0, dy=2500)
        until("it to go on", lambda: page.js("scrollY") > 250)

    @own_cef
    def test_swipes(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.go(self.web.url("/two"))
        time.sleep(0.5)
        # not far enough, and changed their mind
        self.swipe(-20, steps=5)
        self.swipe(-20, steps=14, back=12)
        time.sleep(0.5)
        self.assertEqual([t["url"] for t in surf.targets()], [self.web.url("/two")])
        self.swipe(-20, steps=14)
        surf.page(self.web.url("/"))
        time.sleep(0.5)
        self.swipe(20, steps=14)
        surf.page(self.web.url("/two"))
        # nothing further on
        self.swipe(20, steps=14)
        # and with a finger
        self.touch("begin", 200, 200)
        for x in range(210, 480, 15):
            self.touch("update", x, 200)
        self.touch("end", 480, 200)
        surf.page(self.web.url("/"))


COPY = """<title>Copy</title><button id=api>api</button><button id=old>old</button><button id=image>image</button>
<p id=p>some <b>bold</b> words</p><textarea id=t></textarea><div id=rich contenteditable style="min-height:40px"></div>
<script>window.got = []; window.said = 'none';
const did = p => p.then(() => said = 'yes', e => said = e.name);
api.onclick = () => did(navigator.clipboard.writeText('https://youtu.be/x?t=42'));
old.onclick = () => { const a = document.createElement('textarea'); a.value = 'the old way'; document.body.append(a);
  a.select(); said = document.execCommand('copy') ? 'yes' : 'no'; a.remove(); };
image.onclick = () => did((async () => { const c = document.createElement('canvas'); c.width = 30; c.height = 20;
  c.getContext('2d').fillRect(0, 0, 9, 9);
  const png = await new Promise(r => c.toBlob(r)); await navigator.clipboard.write([new ClipboardItem({'image/png': png})]); })());
document.addEventListener('paste', e => got.push([...e.clipboardData.items].map(i => i.kind + ' ' + i.type)));
</script>"""

# Another app: says what is on the clipboard, or puts something there.
OTHER = r"""
import gi, sys
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, GObject, Gtk
Gtk.init()
clipboard, loop = Gdk.Display.get_default().get_clipboard(), GLib.MainLoop()
if sys.argv[1] == "read":
    def done(c, r):
        print(repr((c.read_text_finish(r) or "")), flush=True); loop.quit()
    def image(c, r):
        t = c.read_texture_finish(r); print(t.get_width(), t.get_height(), flush=True); loop.quit()
    def start():
        if clipboard.get_formats().contain_gtype(Gdk.Texture): clipboard.read_texture_async(None, image)
        else: clipboard.read_text_async(None, done)
    GLib.timeout_add(500, start)
else:
    if sys.argv[1] == "image":
        data = GLib.Bytes.new(bytes(4 * 12 * 7))
        value = GObject.Value(Gdk.Texture, Gdk.MemoryTexture.new(12, 7, Gdk.MemoryFormat.R8G8B8A8, data, 48))
        parts = [Gdk.ContentProvider.new_for_value(value)]
    elif sys.argv[1] == "file":
        value = Gdk.FileList.new_from_list([Gio.File.new_for_path(sys.argv[2])])
        parts = [Gdk.ContentProvider.new_for_value(value)]
    else:
        parts = [Gdk.ContentProvider.new_for_bytes("text/html", GLib.Bytes.new(b"<i>slanted</i>")),
                 Gdk.ContentProvider.new_for_value("slanted")]
    clipboard.set_content(Gdk.ContentProvider.new_union(parts))
    print("there", flush=True)
GLib.timeout_add_seconds(20, loop.quit)
loop.run()
"""


class ClipboardTest(SurfTest):
    pages = {"/": COPY}

    def other(self, *what):
        env = {**os.environ, "GDK_BACKEND": "x11", "GTK_A11Y": "none"}
        app = subprocess.Popen([sys.executable, "-c", OTHER, *what], stdout=subprocess.PIPE, text=True, env=env)
        self.addCleanup(app.stdout.close)
        self.addCleanup(app.wait)
        self.addCleanup(app.kill)
        said = app.stdout.readline().strip()
        time.sleep(0.5)
        return said

    def test_what_pages_copy(self):
        page = self.surf.go(self.web.url("/"))
        for button, there in (("api", "'https://youtu.be/x?t=42'"), ("old", "'the old way'"), ("image", "30 20")):
            with self.subTest(button):
                page.js("said = 'none'")
                self.surf.press(page, "#" + button)
                until("the copy", lambda: page.js("said") == "yes")
                time.sleep(0.5)
                self.assertEqual(self.other("read"), there)

    @own_cef
    def test_pasting(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        for keys in ("Ctrl+v", "Shift+Insert"):
            with self.subTest(keys):
                self.assertEqual(self.other("html"), "there")
                page.js("rich.innerHTML = ''; got = []")
                surf.press(page, "#rich")
                surf.keys(keys)
                until("it", lambda: "<i" in page.js("rich.innerHTML"))
                self.assertEqual(page.js("got.length"), 1)
        page.js("rich.innerHTML = ''")
        surf.keys("Ctrl+Shift+v")
        until("only the words", lambda: page.js("rich.innerHTML") == "slanted")
        self.assertEqual(self.other("image"), "there")
        page.js("got = []")
        surf.keys("Ctrl+v")
        until("the image", lambda: page.js("got.flat().join()") == "file image/png")
        file = surf.path("report.txt")
        with open(file, "w") as f:
            f.write("hello")
        self.assertEqual(self.other("file", file), "there")
        page.js("got = []")
        surf.keys("Ctrl+v")
        until("the file", lambda: "file text/plain" in page.js("got.flat().join()"))

    def test_composed(self):
        """A character by its number, as GTK's input method composes it."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#t")
        page.js("t.value = ''; seen = []; for (const e of ['compositionstart', 'compositionend']) t.addEventListener(e, () => seen.push(e)); 0")
        surf.keys("Ctrl+Shift+u")
        surf.type("263a")
        until("what was typed so far", lambda: "263a" in page.js("t.value"))
        surf.keys("Enter")
        until("the character", lambda: page.js("t.value") == "\u263a")
        surf.keys("Ctrl+Shift+u")
        surf.type("26")
        surf.keys("Esc")
        until("only the first", lambda: page.js("t.value") == "\u263a")

    @own_cef  # (on X11 a stock one's own clipboard takes it from GTK's now and then)
    def test_copy_and_cut(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#t")
        surf.type("words")
        surf.keys("Ctrl+a")
        surf.keys("Ctrl+c")
        time.sleep(0.5)
        self.assertEqual(self.other("read"), "'words'")
        surf.keys("Ctrl+x")
        until("it gone", lambda: page.js("t.value") == "")
        surf.keys("Ctrl+v")
        surf.keys("Ctrl+v")
        until("it back", lambda: page.js("t.value") == "wordswords")
