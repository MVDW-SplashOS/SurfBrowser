"""Video, full screen, reader view, printing, saving, uploads, spelling."""

import os
import time

from surf import SurfTest, until

VIDEO = """<title>Video</title><style>body{margin:0}</style><video id=v width=320 height=180 muted></video>
<button id=full onclick="document.querySelector('#v').requestFullscreen()">full</button>
<button id=pip onclick="document.querySelector('#v').requestPictureInPicture()">pip</button><script>
const c = document.createElement('canvas'); c.width = 320; c.height = 180;
const x = c.getContext('2d'); let n = 0;
setInterval(() => { x.fillStyle = `hsl(${n++ * 9 % 360} 90% 50%)`; x.fillRect(0, 0, 320, 180) }, 50);
const v = document.querySelector('#v'); v.srcObject = c.captureStream(); v.play()</script>"""
ARTICLE = "<title>Article</title><article><h1>A Long Read</h1>" + "<p>" + "Some words, and more words. " * 60 + "</p>" + (
    "<p>" + "Another paragraph with sentences in it. " * 40 + "</p>") * 4 + "</article>"  # fmt: skip
FORM = "<title>Form</title><input type=file id=one><input type=file id=many multiple><textarea id=t rows=5></textarea>"
PAGES = {"/video": VIDEO, "/article": ARTICLE, "/form": FORM}


class VideoTest(SurfTest):
    pages = PAGES

    def test_full_screen(self):
        surf = self.surf
        page = surf.go(self.web.url("/video"))
        surf.press(page, "#full")
        until("full screen", lambda: page.js("!!document.fullscreenElement"))
        surf.find("localhost is full screen")
        # (GTK draws an edge around windows of an X server that has no transparent ones)
        until("all of it", lambda: page.js("innerHeight") >= 890)
        surf.gone("localhost is full screen")
        # the top of the screen brings it back, and it stays under the pointer
        surf.input.move(640, 0)
        pill = surf.find("localhost is full screen")
        surf.input.move(*pill.spot())
        time.sleep(4)
        self.assertTrue(pill.showing)
        surf.input.move(640, 600)
        surf.gone("localhost is full screen")
        surf.keys("Esc")
        until("the page again", lambda: not page.js("!!document.fullscreenElement"))
        surf.find("Reload", "button")
        surf.press(page, "#full")
        surf.click("Exit Full Screen (Esc)", "button")
        until("the page again", lambda: not page.js("!!document.fullscreenElement"))

    def test_the_browser_in_full_screen(self):
        surf = self.surf
        page = surf.go(self.web.url("/video"))
        surf.keys("F11")
        surf.find("Surf is full screen")
        surf.gone("Reload", "button")
        surf.keys("Ctrl+l")  # the bars, for as long as the address bar is used
        surf.find("Reload", "button")
        surf.press(page, "body")
        surf.gone("Reload", "button")
        surf.input.move(640, 300)
        surf.input.move(640, 0)
        surf.click("Exit Full Screen (F11)", "button")
        surf.find("Reload", "button")
        # and with the page in full screen as well
        surf.press(page, "#full")
        until("full screen", lambda: page.js("!!document.fullscreenElement"))
        surf.find("localhost is full screen")
        surf.keys("F11")
        until("the page again", lambda: not page.js("!!document.fullscreenElement"))
        surf.find("Reload", "button")

    def test_picture_in_picture(self):
        surf = self.surf
        page = surf.go(self.web.url("/video"))
        count = len(surf.windows())
        surf.press(page, "#pip")
        until("its window", lambda: len(surf.windows()) > count)
        surf.do("win.picture-in-picture")
        until("it to close", lambda: len(surf.windows()) == count)


class ReaderTest(SurfTest):
    pages = PAGES

    def test_reader_view(self):
        surf = self.surf
        surf.go(self.web.url("/article"))
        surf.click("Reader View (Ctrl+Alt+R)", "button")
        surf.find("Close Reader View (Ctrl+Alt+R)")
        surf.keys("Ctrl+Alt+r")
        surf.find("Reader View (Ctrl+Alt+R)")


class FilesTest(SurfTest):
    pages = PAGES

    def test_uploads(self):
        surf = self.surf
        file = surf.path("upload.txt")
        with open(file, "w") as f:
            f.write("contents")
        page = surf.go(self.web.url("/form"))
        for field in ("one", "many"):
            surf.press(page, "#" + field)
            surf.choose_file(file)
            until("the file", lambda f=field: page.js(f"document.querySelector('#{f}').files[0]?.name") == "upload.txt")

    def test_saving_a_page(self):
        surf = self.surf
        surf.go(self.web.url("/article"))
        surf.keys("Ctrl+s")
        file = surf.path("Downloads/saved.mhtml")
        surf.find("Save", "dialog")
        surf.fields("Name:")[0].write(file)
        surf.click("Save", "button")
        until("the file", lambda: os.path.exists(file) and os.path.getsize(file) > 1000)

    def test_printing_to_a_file(self):
        surf = self.surf
        surf.go(self.web.url("/article"))
        surf.keys("Ctrl+p")
        surf.dialog("Print")
        surf.point(surf.find("Print to File", "table row"))
        surf.click("Print", "button")
        until("a PDF", lambda: [f for d, _, fs in os.walk(surf.home) for f in fs if f.endswith(".pdf")], 25)


class SpellingTest(SurfTest):
    pages = PAGES

    def test_suggestions(self):
        surf = self.surf
        page = surf.go(self.web.url("/form"))
        surf.press(page, "#t")
        surf.type("wrold ")
        page.js("document.querySelector('#t').blur()")
        x, y = surf.spot(page, "#t")
        surf.input.click(x - 60, y - 25)
        time.sleep(1.5)
        surf.input.click(x - 60, y - 25, 3)
        surf.menu("ctx.select-all")
