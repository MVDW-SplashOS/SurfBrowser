"""What another app's window gives: files, text and links dropped on a page."""

import os
import subprocess
import sys
import time

from surf import SurfTest, until


class DroppingTest(SurfTest):
    pages = {
        "/": "<title>Drop</title><body style='margin:0;height:700px'><script>got = []; left = 0;"
        "ondragover = e => e.preventDefault(); ondragleave = () => left++;"
        "ondrop = e => { e.preventDefault(); const d = e.dataTransfer;"
        " got = [[...d.files].map(f => f.name + ' ' + f.size), d.getData('text/plain'), d.getData('text/html'), d.getData('text/uri-list')]; }"
        "</script>",
    }
    ROWS = {"File": 30, "Text": 90, "Link": 150, "Other": 210}

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.page.js("got = []; left = 0")
        file = self.surf.path("a file.txt")
        with open(file, "w") as f:
            f.write("hello")
        count = len(self.surf.input.windows())
        here = os.path.dirname(os.path.realpath(__file__))
        env = {**os.environ, "GDK_BACKEND": "x11", "GSK_RENDERER": "cairo", "GTK_A11Y": "none"}
        self.other = subprocess.Popen([sys.executable, os.path.join(here, "dragged.py"), file], env=env)
        self.addCleanup(self.other.wait)
        self.addCleanup(self.other.terminate)
        until("the other window", lambda: len(self.surf.input.windows()) > count)
        time.sleep(1)

    def drag(self, what, *way, slow=True):
        mouse = self.surf.input
        x, y = 80, self.ROWS[what]
        mouse.move(x, y)
        time.sleep(0.3)
        mouse.button(1, 1)
        for tx, ty in way:
            for i in range(1, 16):
                mouse.move(x + (tx - x) * i / 15, y + (ty - y) * i / 15)
                time.sleep(0.02 if slow else 0)
            x, y = tx, ty
            time.sleep(0.4 if slow else 0)
        mouse.button(1, 0)

    def got(self):
        return until("the drop", lambda: self.page.js("got"))

    def test_a_file(self):
        self.drag("File", (600, 500))
        self.assertEqual(self.got()[0], ["a file.txt 5"])

    def test_text(self):
        self.drag("Text", (600, 500))
        files, text, html, link = self.got()
        self.assertEqual((files, text), ([], "bold words"))
        self.assertIn("<b>bold</b> words", html)
        self.assertEqual(link, "")

    def test_a_link(self):
        self.drag("Link", (600, 500))
        self.assertIn("https://dropped.example/", self.got()[3])

    def test_let_go_at_once(self):
        """(before what is dragged was read)"""
        self.drag("Text", (600, 500), slow=False)
        self.assertEqual(self.got()[1], "bold words")

    def test_past_it_and_nothing_known(self):
        self.drag("Text", (600, 500), (80, 210))
        until("it to leave", lambda: self.page.js("left"))
        self.drag("Other", (600, 500))
        time.sleep(1)
        self.assertEqual(self.page.js("got"), [])
