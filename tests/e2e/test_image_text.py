"""Text in Image: the menu item, its dialog, and where the text goes. The
reader (splash-ocr) is made up; SplashOCR has tests of its own."""

import hashlib
import json
import os
import struct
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
        "/": "<title>One</title><img id=i src=/i.png><img id=none src=/none.png width=50 height=50 alt=none>",
        "/two": "<title>Two</title>two",
        "/i.png": ("image/png", png(400, 200)),
    }

    @classmethod
    def before(cls):
        surf = cls.surf
        program = surf.path("splash-ocr")
        with open(program, "w") as f:
            f.write(f"#!/bin/sh\nhead -c 23 > '{surf.path('asked')}'\ncat > /dev/null\ncat '{surf.path('says')}'\n")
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

    def says(self, lines):
        with open(self.surf.path("says"), "w") as f:
            f.write(reader(lines))

    def open(self, selector="#i"):
        self.surf.press(self.page, selector, 3)
        self.surf.menu("ctx.image-text", close=False)
        self.surf.dialog("Text in Image")

    def button(self, name):
        return until(name, lambda: next((b for b in self.surf.all(name, "button") if b.enabled), None))

    def test_1_copy_and_search(self):
        surf = self.surf
        surf.set(search_engine="other", search_url=self.web.url("/two?q=%s"))
        self.open()
        self.button("Copy All").click()
        surf.containing("Text Copied")
        with open(surf.path("asked"), "rb") as f:
            self.assertEqual(f.read(), b"P7\nWIDTH 400\nHEIGHT 200")
        self.assertFalse(surf.find("Search", "button").enabled)
        self.button("Select All").click()
        self.button("Search").click()
        until("the search", lambda: any("Le%20chat" in t["url"] or "Le+chat" in t["url"] for t in surf.targets("page")))
        surf.gone("Text in Image", "dialog")
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_1b_a_search_from_another_app(self):
        """SplashMedia's Text in Picture."""
        surf = self.surf
        surf.set(search_engine="other", search_url=self.web.url("/two?q=%s"))
        surf.launch("--search=example.org & more")
        until("the search", lambda: any("?q=example.org" in t["url"] and "more" in t["url"] for t in surf.targets("page")))
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_2_translate(self):
        surf = self.surf
        self.open()
        self.button("Translate").click()
        page = until("the page", lambda: next((t["url"] for t in surf.targets("page") if "/splash-ocr/text-" in t["url"]), None))
        text = lambda: surf.page(page).js("document.body.innerText")  # noqa: E731
        # by itself, and as one paragraph
        until("it translated", lambda: " ".join(LINES).upper() in text())
        file = page.removeprefix("file://")
        self.assertEqual(os.stat(file).st_mode & 0o777, 0o600)
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_3_a_few_words_ask_for_the_language(self):
        surf = self.surf
        self.says(["Menu"])
        self.open()
        self.button("Translate").click()
        until("the question", lambda: surf.all("Show Original") or surf.all("Translate", "button"))
        surf.containing("Translated on this computer")
        surf.keys("Esc")
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_4_nothing_to_read(self):
        surf = self.surf
        self.says([])
        self.open()
        surf.containing("No Text in This Image")
        self.assertFalse(surf.find("Copy All", "button").enabled)
        surf.close("Text in Image")
        surf.keys("Esc")  # (the menu: picked over the accessibility bus, it stays open)
        # the reader fails
        with open(surf.path("says"), "w") as f:
            f.write("no")
        self.open()
        surf.containing("This Image Cannot Be Read")
        surf.close("Text in Image")
