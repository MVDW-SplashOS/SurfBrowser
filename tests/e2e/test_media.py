"""Video, full screen, reader view, printing, saving, uploads, spelling."""

import os
import time

from surf import SurfTest, own_cef, until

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

    def test_another_tab_ends_it(self):
        surf = self.surf
        page = surf.go(self.web.url("/video"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/form"))
        surf.keys("Ctrl+Tab")
        surf.press(page, "#full")
        until("full screen", lambda: page.js("!!document.fullscreenElement"))
        time.sleep(1)
        surf.keys("Ctrl+Tab")
        surf.find("Reload", "button")
        # from behind another it gets none
        page.js("document.querySelector('#v').requestFullscreen().catch(() => 0); 0", gesture=True)
        time.sleep(1)
        surf.find("Reload", "button")
        surf.keys("Ctrl+Tab")  # (a hidden page leaves it when it is shown)
        until("the page again", lambda: not page.js("!!document.fullscreenElement"))
        surf.find("Reload", "button")
        # and out of it with the browser's own full screen on
        surf.keys("F11")
        surf.gone("Reload", "button")
        surf.press(page, "#full")
        until("full screen", lambda: page.js("!!document.fullscreenElement"))
        time.sleep(1)
        surf.keys("Esc")
        until("the page again", lambda: not page.js("!!document.fullscreenElement"))
        surf.keys("F11")
        surf.find("Reload", "button")

    def test_picture_in_picture(self):
        surf = self.surf
        page = surf.go(self.web.url("/video"))
        count = len(surf.windows())
        surf.press(page, "#pip")
        until("its window", lambda: len(surf.windows()) > count)
        surf.do("win.picture-in-picture")
        until("it to close", lambda: len(surf.windows()) == count)
        # Alt+P in it, and its Close button
        for end in ("Alt+p", "Close"):
            surf.press(page, "#pip")
            until("its window", lambda: len(surf.windows()) > count)
            time.sleep(1)
            if end == "Close":
                pip = next(w for w in surf.windows() if "Picture-in-Picture" in w.name)
                pip.act("window.close")
            else:
                surf.keys(end)
            until("it to close", lambda: len(surf.windows()) == count)


class PipFromSurfTest(SurfTest):
    """Picture-in-Picture without the page's own button."""

    pages = {
        "/": VIDEO,
        "/frame": "<title>Framed</title><iframe src='/' width=600 height=300></iframe>",
        "/other": "<title>Other</title><script>document.write(`<iframe src='http://127.0.0.1:${location.port}/' width=600 height=300>`)</script>",
    }

    def go_in_and_out(self, path):
        self.surf.go(self.web.url(path))
        self.in_and_out()

    def in_and_out(self):
        surf = self.surf
        count = len(surf.windows())
        time.sleep(2)
        surf.keys("Alt+p")
        until("its window", lambda: len(surf.windows()) > count)
        time.sleep(1)
        surf.keys("Alt+p")
        until("it to close", lambda: len(surf.windows()) == count)

    def test_a_page(self):
        self.go_in_and_out("/")

    def test_a_frame(self):
        for path in ("/frame", "/other"):  # (the second is another site's)
            with self.subTest(path):
                self.go_in_and_out(path)
        # back to the first, which was kept
        self.surf.keys("Alt+Left")
        until("the first", lambda: self.surf.tabs() == ["Framed"])
        self.in_and_out()

    def test_a_tab_that_closes(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/"))
        count = len(surf.windows())
        time.sleep(2)
        surf.do("win.picture-in-picture")
        until("its window", lambda: len(surf.windows()) > count)
        surf.do("win.close-tab")
        until("both to go", lambda: len(surf.windows()) == count and len(surf.tabs()) == 1)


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


class ChoosersTest(SurfTest):
    """Every way a page can ask for files, and print."""

    pages = {
        "/": "<title>Files</title><input type=file id=image accept='image/*,.txt'>"
        "<input type=file id=folder webkitdirectory><button id=save>save</button><button id=look>look</button>"
        "<button id=edit>edit</button><script>saved = looked = edited = ''; dir = null;"
        "save.onclick = async () => { try { const h = await showSaveFilePicker({suggestedName: name || 'notes.txt'});"
        " const w = await h.createWritable(); await w.write('kept'); await w.close(); saved = h.name; }"
        " catch (e) { saved = e.name; } };"
        "look.onclick = async () => { try { dir = await showDirectoryPicker(); const l = [];"
        " for await (const n of dir.keys()) l.push(n); looked = l.sort().join(); } catch (e) { looked = e.name; } };"
        "edit.onclick = async () => { edited = await dir.requestPermission({mode: 'readwrite'}); };</script>",
        "/framed": "<title>Framed</title><button id=b onclick='frames[0].print()'>print</button><iframe src=/inner></iframe>",
        "/inner": "<title>Inner</title><p>only this",
    }

    def setUp(self):
        self.folder = self.surf.path("files")
        os.makedirs(self.folder, exist_ok=True)
        for name in ("a.txt", "b.txt"):
            with open(os.path.join(self.folder, name), "w") as f:
                f.write(name)

    def dialogs(self):
        return [w for w in self.surf.windows() if w.role in ("dialog", "file chooser")]

    def names(self, page, field):
        return page.js(f"[...document.querySelector('#{field}').files].map(f => f.name).sort()")

    def test_a_file(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#image")
        surf.choose_file(os.path.join(self.folder, "a.txt"))
        until("the file", lambda: self.names(page, "image") == ["a.txt"])
        # another, and then not
        surf.press(page, "#image")
        until("the dialog", self.dialogs)
        time.sleep(0.5)
        surf.keys("Escape")
        until("it to close", lambda: not self.dialogs())

    @own_cef
    def test_a_folder(self):
        """Chromium's own question, which a page of Surf's crashed on."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        for answer, files in (("Cancel", []), ("Upload", ["a.txt", "b.txt"])):
            surf.press(page, "#folder")
            surf.choose_file(self.folder)
            surf.answer("Upload 2 files to this site?", answer)
            until("the files", lambda f=files: self.names(page, "folder") == f)
        # the page goes while it asks
        surf.press(page, "#folder")
        surf.choose_file(self.folder)
        surf.containing("Upload 2 files to this site?")
        page.js("location.href = '/inner'; 0")
        surf.gone(lambda n: "Upload 2 files" in n)
        surf.go(self.web.url("/"))

    @own_cef
    def test_a_folder_to_work_in(self):
        """It was a chooser for files."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#look")
        surf.choose_file(self.folder)
        surf.answer("Allow this site to view and copy files?", "Allow")
        until("the files", lambda: page.js("looked") == "a.txt,b.txt")
        for answer, state in (("Cancel", "prompt"), ("Save changes", "granted")):
            page.js("edited = ''; 0")
            surf.press(page, "#edit")
            surf.answer("Save changes to files?", answer)
            until("the answer", lambda s=state: page.js("edited") == s)
        # not everything: the home folder has the system's own files
        surf.press(page, "#look")
        surf.choose_file(surf.home)
        surf.answer("Can't open this folder", "Cancel")
        until("no", lambda: page.js("looked") == "AbortError")

    @own_cef
    def test_saving_from_a_page(self):
        surf = self.surf
        for name in ("notes.txt", "run.desktop"):
            page = surf.go(self.web.url("/"))
            page.js(f"name = '{name}'; 0")
            surf.press(page, "#save")
            until("the dialog", self.dialogs)
            file = os.path.join(self.folder, name)
            surf.fields("Name:")[0].write(file)
            surf.click("Save", "button")
            until("it to close", lambda: not self.dialogs())
            if name.endswith(".desktop"):
                surf.answer("Save run.desktop?", "Save")
            until("the file", lambda n=name: page.js("saved") == n)
            with open(file) as f:
                self.assertEqual(f.read(), "kept")

    def test_printing(self):
        surf = self.surf
        page = surf.go(self.web.url("/framed"))
        surf.press(page, "#b")
        surf.dialog("Print")
        surf.keys("Escape")
        surf.gone("Print", "dialog")
