"""What is there for the odd page: images GTK cannot read, a form with two
things to keep, an answer taken back, an app with its own icon."""

import base64
import json
import os
import time

from gi.repository import GLib
from surf import SurfTest, own_cef, until

SVG = "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='64' height='64' fill='red'/></svg>"
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)
IMAGES = """<title>Images</title><style>img {width: 80px; height: 80px; background: silver}</style>
<img id=svg src=/a.svg><img id=webp><img id=gone src=/none.png><img id=blob><img id=lost><img id=data><script>
(async () => { const c = new OffscreenCanvas(8, 8); c.getContext('2d').fillRect(0, 0, 8, 8);
const read = (b) => new Promise(ok => { const r = new FileReader(); r.onload = () => ok(r.result); r.readAsDataURL(b); });
const b = await c.convertToBlob({type: 'image/webp'}); webp.src = await read(b);
data.src = 'data:text/plain,words';
blob.src = URL.createObjectURL(b); const u = URL.createObjectURL(b); lost.src = u; await lost.decode(); URL.revokeObjectURL(u);
document.title = 'Ready'; })()</script>"""


class CopyImagesTest(SurfTest):
    pages = {"/": IMAGES, "/a.svg": ("image/svg+xml", SVG)}

    def test_every_kind(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        until("the images", lambda: page.js("document.title") == "Ready")
        for image, fails in (("svg", ""), ("webp", ""), ("blob", ""), ("lost", ""), ("data", "not an image")):
            with self.subTest(image):
                before = len(surf.output())
                surf.press(page, "#" + image, 3)
                surf.menu("ctx.image-copy")
                if fails:
                    until("why not", lambda: fails in surf.output()[before:])  # noqa: B023
                else:
                    time.sleep(1)
                    self.assertNotIn("copy image", surf.output()[before:])


class ShopTest(SurfTest):
    """A form with both an address and a card: one question after the other."""

    pages = {
        "/": "<title>Shop</title><form action=/paid method=post><input id=name name=name autocomplete=name>"
        "<input id=street name=street autocomplete=address-line1><input id=city name=city autocomplete=address-level2>"
        "<input id=zip name=zip autocomplete=postal-code><br><input id=number name=number autocomplete=cc-number>"
        "<input id=until name=until autocomplete=cc-exp><button id=go>Pay</button></form>",
        "/paid": "<title>Paid</title>",
    }
    FIELDS = {"name": "Ann Smith", "street": "Main 1", "city": "Paris", "zip": "75001",
              "number": "4111111111111111", "until": "12/39"}  # fmt: skip

    def pay(self):
        page = self.surf.go(self.web.url("/"))
        for field, text in self.FIELDS.items():
            self.surf.press(page, "#" + field)
            self.surf.type(text)
        self.surf.keys("Return")
        until("the next page", lambda: "Paid" in self.surf.tabs())

    def test_both_are_asked(self):
        surf = self.surf
        self.pay()
        asked = []
        for _ in range(2):
            question = until(f"a question after {asked}", lambda: [q for q in ("Save This Address?", "Save This Payment Card?") if surf.all(q)])
            self.assertEqual(len(question), 1)
            asked += question
            surf.answer(question[0], "Not Now")
            surf.gone(question[0])
        self.assertEqual(sorted(asked), ["Save This Address?", "Save This Payment Card?"])
        # told no: not again
        self.pay()
        time.sleep(2)
        self.assertFalse(surf.all("Not Now", "button"))


@own_cef
class AnswerTakenBackTest(SurfTest):
    pages = {"/": "<title>Asks</title><p>hello"}

    def test_in_site_settings(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        page.js("Notification.requestPermission(); 0", gesture=True)
        surf.answer("Show notifications", "Allow")
        state = lambda: page.js("Notification.permission")  # noqa: E731
        until("it allowed", lambda: state() == "granted")
        for after in ("denied", "granted"):
            surf.click("Site Settings", "toggle button")
            row = until("its switch", lambda: surf.all(lambda n: "otification" in n, "check box") or surf.all(lambda n: "otification" in n, "switch"))[0]
            row.act("toggle")
            surf.keys("Esc")
            until(after, lambda a=after: state() == a)


class AppIconTest(SurfTest):
    pages = {
        "/": "<title>My App</title><link rel=manifest href=/app.json>",
        "/app.json": ("application/manifest+json", json.dumps({
            "name": "My App", "start_url": "/", "display": "standalone",
            "icons": [{"src": "/none.png", "sizes": "256x256"}, {"src": "/icon.png", "sizes": "512x512"}],
        })),
        "/icon.png": ("image/png", PNG),
    }  # fmt: skip

    def test_the_first_that_is_there(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.do("win.install-app")
        surf.answer("Install as App?", "Install")
        until("the app", lambda: os.path.exists(os.path.join(surf.data, "apps.json")))
        asked = [r[1] if isinstance(r, tuple) else r for r in self.web.requests]
        self.assertTrue(any("icon.png" in str(r) for r in asked), asked)


class AboutTest(SurfTest):
    env = {"SURF_TEST_MESSAGES": "1"}
    pages = {"/": "<title>One</title>", "/two": "<title>Two</title>"}

    def test_it_says_which(self):
        surf = self.surf
        surf.app_do("about")
        surf.find("SplashOS")
        surf.keys("Esc")

    def test_messages_with_a_window(self):
        """What extensions ask of a window that is there."""
        surf = self.surf
        surf.go(self.web.url("/"))
        for message in (
            {"type": "open_popup", "window": "w1", "extension": "none"},
            {"type": "side_panel", "window": "w1", "extension": "none", "open": True},
            {"type": "side_panel", "window": "w1", "extension": "none"},
            {"type": "bookmarks_merge", "folders": [], "items": [{"title": "Theirs", "url": "https://theirs.example/", "folder": ""}]},
            {"type": "search", "text": "words", "where": "current"},
        ):
            surf.app_do("test-message", GLib.Variant("s", json.dumps({"request": 99, **message})))
            time.sleep(0.5)
        self.assertIsNone(surf.process.poll())
        with open(os.path.join(surf.data, "bookmarks.json")) as f:
            self.assertIn("theirs.example", f.read())

    def test_tabs_and_groups(self):
        """What extensions ask of tabs that Surf does not do."""
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/two"))
        both = list(range(1, 9))  # (whichever theirs are)
        for message in (
            {"type": "group_tabs", "window": "w1", "browsers": both, "group": 999},
            {"type": "update_group", "window": "w1", "group": 999, "title": "x"},
            {"type": "group_tabs", "window": "w1", "browsers": both},
            {"type": "move_tabs", "browsers": both, "index": 0},
            {"type": "ungroup_tabs", "browsers": both},
        ):
            surf.app_do("test-message", GLib.Variant("s", json.dumps({"request": 99, **message})))
            time.sleep(0.6)
        self.assertEqual(sorted(surf.tabs()), ["One", "Two"])
        self.assertIsNone(surf.process.poll())
