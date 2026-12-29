"""Text in images: selecting it as other text, and where it goes. The
reader (splash-ocr) is made up; SplashOCR has tests of its own."""

import hashlib
import json
import os
import struct
import time
import zlib

from surf import SurfTest, until
from test_translate import FILES, SERVER, WORKER, packed

LINES = [
    "Le chat est sur la table et il regarde les oiseaux dans le jardin,",
    "puis il descend et va dormir pendant que les enfants jouent dehors.",
]


def png(width, height):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    rows = (b"\0" + b"\xf0\xf0\xe0" * width) * height
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def reader(lines):
    """What splash-ocr would say of lines below each other."""
    found = []
    for i, text in enumerate(lines):
        y = 20 + 30 * i
        at = [(k + 0.5) / len(text) for k in range(len(text))]
        found.append({"quad": [[20, y], [380, y], [380, y + 22], [20, y + 22]], "text": text, "at": at, "sure": 1})
    return json.dumps({"width": 400, "height": 200, "lines": found})


class ImageTextTest(SurfTest):
    pages = {
        "/": """<title>One</title><style>body { margin: 20px } img { display: block; margin: 0 0 20px }</style>
            <script>
              window.log = [];
              for (const n of ['click', 'pointercancel', 'dragstart', 'mousemove'])
                addEventListener(n, e => log.push(n), true);
            </script>
            <img id=i src=/i.png>
            <a href="#there"><img id=link src=/i.png?link></a>
            <div id=under style="position: relative; width: 300px; height: 150px; overflow: hidden">
              <img src=/i.png?under style="width: 300px; height: 100px; object-fit: cover">
              <button style="position: absolute; inset: 0; width: 100%; background: none; border: 0"></button>
            </div>
            <p id=p>Text of the page itself</p>
            <div style="height: 2000px"></div>""",
        "/two": "<title>Two</title>two",
        "/i.png": ("image/png", png(400, 200)),
    }

    @classmethod
    def before(cls):
        surf = cls.surf
        program = surf.path("splash-ocr")
        with open(program, "w") as f:
            # (more than one may run: the file is never there half written)
            asked = surf.path("asked")
            f.write(f"#!/bin/sh\nhead -c 23 > '{asked}'.$$\nmv '{asked}'.$$ '{asked}'\ncat > /dev/null\nsleep $(cat '{surf.path('wait')}')\ncat '{surf.path('says')}'\n")
        os.chmod(program, 0o755)
        with open(surf.path("worker.js"), "w") as f:
            f.write(WORKER)
        surf.extra.update(SPLASH_OCR=program, SURF_TEST_TRANSLATOR=surf.path("worker.js"))
        records = []
        for kind in ("model", "lex", "vocab"):
            data = packed(kind.encode())
            cls.web.pages[FILES + kind] = ("application/octet-stream", data)
            records.append({
                "sourceLanguage": "fr", "targetLanguage": "en", "version": "2.1", "fileType": kind, "name": kind,
                "decompressedSize": len(kind), "filter_expression": "",
                "attachment": {"location": kind, "hash": hashlib.sha256(data).hexdigest(), "size": len(data)},
            })  # fmt: skip
        cls.web.pages[SERVER] = ("application/json", json.dumps({"data": records}))

    def setUp(self):
        self.says(LINES)
        self.page = self.surf.go(self.web.url("/"))

    def says(self, lines, wait=0):
        self.write(reader(lines), wait)

    def write(self, says, wait=0):
        with open(self.surf.path("says"), "w") as f:
            f.write(says)
        with open(self.surf.path("wait"), "w") as f:
            f.write(str(wait))

    # Points of the picture (400 × 200): the first line is at 31, the second
    # at 61, and the letters go from 20 to 380.
    def at(self, selector, x, y):
        self.page.js("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
        ox, oy = self.surf.origin(self.page)
        px, py = self.page.js(
            f"(() => {{ const r = document.querySelector({json.dumps(selector)}).getBoundingClientRect();"
            " return [r.x, r.y] })()"
        )
        return ox + px + x, oy + py + y

    def letter(self, k, line=0):
        return 20 + 360 * k / len(LINES[line])

    def read(self, selector="#i"):
        """The pointer rests on it until the text is known."""
        x, y = self.at(selector, self.letter(2), 31)
        time.sleep(1)  # (Chromium drops what comes before a new page has drawn)

        def text_cursor():
            self.surf.input.move(x + 1, y)
            self.surf.input.move(x, y)
            return self.page.js(f"getComputedStyle(document.querySelector({json.dumps(selector)})).cursor") == "text"

        until("the text is read", text_cursor)

    def drag(self, selector, a, b):
        self.surf.input.drag(*self.at(selector, *a), *self.at(selector, *b))

    def selection(self):
        return self.page.js("getSelection().toString()")

    def selected(self, words):
        until(words, lambda: self.selection() == words)

    def test_1_drag_copy_search(self):
        surf = self.surf
        surf.set(search_engine="other", search_url=self.web.url("/two?q=%s"))
        self.read()
        with open(surf.path("asked"), "rb") as f:
            self.assertEqual(f.read(), b"P7\nWIDTH 400\nHEIGHT 200")
        # the page has nothing of it before the user selects it
        self.assertFalse(self.page.js("!!document.querySelector('surf-image-text')"))
        self.drag("#i", (self.letter(3), 31), (self.letter(7), 31))
        self.selected("chat")
        self.assertEqual(self.page.js("document.querySelector('surf-image-text').shadowRoot"), None)
        # what puts something at selected text finds it where the image has it
        x, y, w, h = self.page.js(
            "(() => { const r = getSelection().getRangeAt(0).getBoundingClientRect(), i = document.querySelector('#i').getBoundingClientRect();"
            " return [r.x - i.x, r.y - i.y, r.width, r.height] })()"
        )
        for has, wanted in ((x, self.letter(3)), (y, 20), (x + w, self.letter(7)), (y + h, 42)):
            self.assertAlmostEqual(has, wanted, delta=2)
        self.assertNotIn("dragstart", self.page.js("log"))
        self.assertNotIn("click", self.page.js("log"))
        # on to the next line, and backwards
        self.drag("#i", (self.letter(4, 1), 61), (self.letter(57), 31))
        self.selected(LINES[0][57:] + "\n" + LINES[1][:4])
        surf.keys("Ctrl+c")
        self.page.js("document.body.insertAdjacentHTML('afterbegin', '<textarea id=t></textarea>'); t.focus()")
        surf.keys("Ctrl+v")
        until("it is pasted", lambda: self.page.js("t.value") == LINES[0][57:] + "\n" + LINES[1][:4])
        self.page.js("t.remove()")
        # twice: a word; the menu is about the words
        surf.input.click(*self.at("#i", self.letter(5), 31), times=2)
        self.selected("chat")
        surf.input.click(*self.at("#i", self.letter(5), 31), 3)
        surf.menu("ctx.search")
        until("the search", lambda: any("?q=chat" in t["url"] for t in surf.targets("page")))
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_1e_another_part_of_it(self):
        """What the points at the ends do (over the accessibility bus)."""
        self.read()
        self.drag("#i", (self.letter(3), 31), (self.letter(7), 31))
        self.selected("chat")
        self.surf.keys("Shift+Right")
        self.surf.keys("Shift+Right")
        self.selected("chat e")
        # still marked, and what the menu is about
        self.assertTrue(self.page.js("!!document.querySelector('surf-image-text')"))
        self.surf.keys("Ctrl+c")
        self.page.js("document.body.insertAdjacentHTML('afterbegin', '<textarea id=t></textarea>'); t.focus()")
        self.surf.keys("Ctrl+v")
        until("it is pasted", lambda: self.page.js("t.value") == "chat e")
        self.page.js("t.remove()")

    def test_1a_the_page_stays_as_it_was(self):
        surf = self.surf
        self.read("#link")
        # a drag selects, and does not follow the link
        self.drag("#link", (self.letter(3), 31), (self.letter(7), 31))
        self.selected("chat")
        self.assertEqual(self.page.js("location.hash"), "")
        # it goes along with the page
        before = self.page.js("scrollY")
        surf.input.click(*self.at("#link", 200, 150), 5)
        until("it scrolled", lambda: self.page.js("scrollY") > before)
        self.assertEqual(self.selection(), "chat")
        # a click, also on text, is the page's
        surf.input.click(*self.at("#link", self.letter(20), 31))
        until("the link", lambda: self.page.js("location.hash") == "#there")
        self.assertEqual(self.selection(), "")
        self.assertFalse(self.page.js("!!document.querySelector('surf-image-text')"))
        # beside the text the image can still be dragged
        self.page.js("log.length = 0")
        self.drag("#link", (200, 150), (260, 170))
        until("a drag", lambda: "dragstart" in self.page.js("log"))
        surf.keys("Esc")
        # and text of the page is selected as before
        self.page.js("getSelection().removeAllRanges(); document.querySelector('#p').scrollIntoView()")
        surf.input.click(*self.at("#p", 10, 8), times=2)
        self.selected("Text")

    def test_1c_under_something_and_cut_off(self):
        """A button over an image that shows only its middle."""
        # 400 × 200 covers 300 × 100: as large as 300 × 150, 25 above it
        self.page.js("document.querySelector('#under').scrollIntoView()")
        time.sleep(1)
        y = 61 * 0.75 - 25
        px = lambda k: self.letter(k, 1) * 0.75  # noqa: E731
        self.surf.input.move(*self.at("#under", px(1), y))
        until("the text cursor", lambda: self.page.js("getComputedStyle(document.querySelector('#under button')).cursor") == "text")
        self.drag("#under", (px(5), y), (px(7), y))
        self.selected("il")

    def test_1d_faster_than_the_reader(self):
        """The drag is over before the image is read."""
        self.says(LINES, wait=2)
        time.sleep(1)
        self.drag("#i", (self.letter(3), 31), (self.letter(7), 31))
        self.assertEqual(self.selection(), "")
        self.selected("chat")

    def test_1f_the_one_under_the_pointer_first(self):
        """Going on to another image: that one is read, and then the first
        goes on where it was, without the pointer."""
        surf = self.surf
        # (they differ in size, also from the page before: that is how the reader
        # here knows them)
        program = surf.path("splash-ocr")
        with open(program) as f:
            before = f.read()
        log = surf.path("read")
        with open(program, "w") as f:
            f.write(
                "#!/bin/sh\nw=$(head -c 12 | tail -c 3)\ncat > /dev/null\n"
                f"echo begin $w >> '{log}'\n"
                f"for i in 1 2 3 4 5 6 7 8 9 10; do sleep 0.15; echo step $w >> '{log}'; done\n"
                f"echo end $w >> '{log}'\ncat '{surf.path('says')}'\n"
            )
        try:
            self.web.pages["/a.png"] = ("image/png", png(440, 200))
            self.web.pages["/b.png"] = ("image/png", png(410, 200))
            self.web.pages["/more"] = "<title>More</title><body style='margin:20px'><img id=a src=/a.png style='display:block'><img id=b src=/b.png style='display:block;margin-top:20px'><p id=p>text</p>"
            self.page = surf.go(self.web.url("/more"))
            time.sleep(1)
            said = lambda: open(log).read().split("\n")[:-1] if os.path.exists(log) else []  # noqa: E731
            surf.input.move(*self.at("#a", 200, 150))
            until("the first begins", lambda: said().count("step 440") >= 2)
            surf.input.move(*self.at("#b", 200, 150))
            until("the second begins", lambda: "begin 410" in said())
            surf.input.move(*self.at("#p", 5, 5))
            until("both are read", lambda: "end 440" in said() and "end 410" in said())
            all = said()
            self.assertLess(all.index("end 410"), all.index("end 440"))
            # it stood still, and did not begin again
            self.assertEqual((all.count("begin 440"), all.count("step 440")), (1, 10))
            between = all[all.index("begin 410") + 1 : all.index("end 410")]
            self.assertLessEqual(between.count("step 440"), 1, all)
            # back on the one that waits: it goes first again
            os.remove(log)
            self.page.js("location.reload()")
            time.sleep(1.5)
            self.page = surf.page(self.web.url("/more"))
            surf.input.move(*self.at("#a", 200, 150))
            until("the first begins", lambda: "begin 440" in said())
            surf.input.move(*self.at("#b", 200, 150))
            until("the second begins", lambda: "begin 410" in said())
            surf.input.move(*self.at("#a", 210, 150))
            until("both are read", lambda: "end 440" in said() and "end 410" in said())
            all = said()
            self.assertLess(all.index("end 440"), all.index("end 410"))
            self.assertEqual((all.count("begin 440"), all.count("begin 410")), (1, 1))
            # another page: what waits is not read for nobody
            os.remove(log)
            self.page.js("location.reload()")
            time.sleep(1.5)
            self.page = surf.page(self.web.url("/more"))
            surf.input.move(*self.at("#a", 200, 150))
            until("the first begins", lambda: "begin 440" in said())
            surf.go(self.web.url("/two"))
            time.sleep(2.5)
            self.assertNotIn("end 440", said())
        finally:
            with open(program, "w") as f:
                f.write(before)

    def test_1g_before_the_letters_are_known(self):
        """Where there is text comes first: that can be marked already."""
        surf = self.surf
        program = surf.path("splash-ocr")
        with open(program) as f:
            before = f.read()
        quads = json.dumps([line["quad"] for line in json.loads(reader(LINES))["lines"]])
        with open(program, "w") as f:
            f.write(f"#!/bin/sh\ncat > /dev/null\n[ $SPLASH_OCR_STEPS ] && echo 'places 1 {quads}'\nsleep $(cat '{surf.path('wait')}')\ncat '{surf.path('says')}'\n")
        try:
            self.says(LINES, wait=5)
            self.page.js("location.reload()")
            time.sleep(1.5)
            self.page = surf.page(self.web.url("/"))
            start = time.time()
            self.read()
            marked = lambda: self.page.js("!!document.querySelector('surf-image-text')")  # noqa: E731
            self.drag("#i", (self.letter(3), 31), (self.letter(7), 31))
            until("it is marked", marked)
            self.assertLess(time.time() - start, 5)
            self.assertEqual(self.selection(), "")
            # the button is up long before the letters come
            self.selected("chat")
            self.assertGreater(time.time() - start, 4)
            self.assertTrue(marked())
            # beside the text it is clear at once that a drag is the page's
            self.page.js("location.reload()")
            time.sleep(1.5)
            self.page = surf.page(self.web.url("/"))
            self.read()
            self.page.js("log.length = 0")
            self.drag("#i", (200, 150), (260, 170))
            until("a drag", lambda: "dragstart" in self.page.js("log"))
            surf.keys("Esc")
        finally:
            with open(program, "w") as f:
                f.write(before)

    def test_1h_the_next_ones_before_the_pointer_is_there(self):
        surf = self.surf
        program, log = surf.path("splash-ocr"), surf.path("sizes")
        with open(program) as f:
            before = f.read()
        with open(program, "w") as f:
            f.write(f"#!/bin/sh\necho $(head -c 12 | tail -c 3) $SPLASH_OCR_GENTLE >> '{log}'\ncat > /dev/null\nsleep 0.1\ncat '{surf.path('says')}'\n")
        try:
            for w in (430, 431, 432, 433):
                self.web.pages[f"/{w}.png"] = ("image/png", png(w, 200))
            img = lambda w, top: f"<img id=a{w} src=/{w}.png style='position:absolute;left:20px;top:{top}px'>"  # noqa: E731
            self.web.pages["/ahead"] = "<title>Ahead</title><body>" + img(430, 20) + img(432, 440) + img(431, 230) + img(433, 4000)
            # (the pointer may be where an image comes: that counts as pointing)
            surf.input.move(*self.at("body", 700, 150))
            self.page = surf.go(self.web.url("/ahead"))
            time.sleep(1.5)
            self.assertFalse(os.path.exists(log), "read before the pointer was on an image")
            surf.input.move(*self.at("#a430", 200, 150))
            said = lambda: open(log).read().split("\n")[:-1] if os.path.exists(log) else []  # noqa: E731
            until("those in view are read", lambda: len(said()) >= 3)
            time.sleep(1)
            # the nearest first, and not the one far below
            self.assertEqual(said(), ["430", "431 1", "432 1"])
            self.drag("#a432", (self.letter(3), 31), (self.letter(7), 31))
            self.assertEqual(self.selection(), "chat")
            self.assertEqual(len(said()), 3)
        finally:
            with open(program, "w") as f:
                f.write(before)

    def test_1b_a_search_from_another_app(self):
        """SplashMedia's text in pictures."""
        surf = self.surf
        surf.set(search_engine="other", search_url=self.web.url("/two?q=%s"))
        surf.launch("--search=example.org & more")
        until("the search", lambda: any("?q=example.org" in t["url"] and "more" in t["url"] for t in surf.targets("page")))
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def translate(self, a, b):
        self.read()
        self.drag("#i", a, b)
        until("a selection", self.selection)
        self.surf.input.click(*self.at("#i", self.letter(1), 31), 3)
        self.surf.menu("ctx.translate")

    def laid(self):
        """The rows that are over the images: they are out of the page's reach."""

        def texts(node, inside):
            inside = inside or node["nodeName"] == "SURF-IMAGE-TEXT"
            for n in node.get("shadowRoots", []) + node.get("children", []):
                yield from texts(n, inside)
            if inside and node["nodeName"] == "#text":
                yield node["nodeValue"]

        return list(texts(self.page.call("DOM.getDocument", depth=-1, pierce=True)["root"], False))

    def test_2_translate(self):
        """In the image itself, and back."""
        surf = self.surf
        tabs = len(surf.tabs())
        self.translate((18, 31), (384, 61))
        until("it translated", lambda: " ".join(self.laid()) == " ".join(LINES).upper())
        rows = self.laid()
        self.assertGreater(len(rows), 1)
        self.assertEqual(self.selection(), "")
        self.assertNotIn("CHAT", self.page.js("document.documentElement.innerText + document.documentElement.outerHTML"))
        self.assertEqual(len(surf.tabs()), tabs)
        # over it the menu has it too
        surf.input.move(*self.at("#i", self.letter(5), 31))
        time.sleep(0.3)
        surf.input.click(*self.at("#i", self.letter(5), 31), 3)
        surf.menu("ctx.show-original")
        until("the original", lambda: not self.laid())
        # another image in its place: gone too
        self.drag("#i", (18, 31), (384, 61))
        until("a selection", self.selection)
        surf.input.click(*self.at("#i", self.letter(1), 31), 3)
        surf.menu("ctx.translate")
        until("it translated", self.laid)
        self.page.js("document.querySelector('#i').src = '/i.png?other'")
        until("it is gone", lambda: not self.laid())

    def test_3_a_few_words_ask_for_the_language(self):
        surf = self.surf
        self.says(["Menu"])
        self.translate((18, 31), (384, 31))
        until("the question", lambda: surf.all("Show Original") or surf.all("Translate", "button"))
        surf.containing("Translated on this computer")
        surf.keys("Esc")
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_4_nothing_to_read(self):
        """No text, or a reader that fails: an image as any other."""
        for says in (lambda: self.says([]), lambda: self.write("no")):
            says()
            self.page = self.surf.go(self.web.url("/"))
            self.page.js("location.reload()")
            time.sleep(1.5)
            self.page = self.surf.page(self.web.url("/"))
            self.surf.input.move(*self.at("#i", self.letter(3), 31))
            time.sleep(1.5)
            self.drag("#i", (self.letter(3), 31), (self.letter(7), 60))
            until("a drag", lambda: "dragstart" in self.page.js("log"))
            self.assertEqual(self.selection(), "")
            self.surf.keys("Esc")
