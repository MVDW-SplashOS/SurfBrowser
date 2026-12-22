"""What each item of a page's right-click menu does."""

import io
import wave

from surf import SurfTest, until


def sound():
    """Ten seconds of silence."""
    file = io.BytesIO()
    with wave.open(file, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(8000)
        w.writeframes(bytes(160000))
    return file.getvalue()


WORDS = "some words to look for that are much longer than what fits in the item of a menu"
PAGES = {
    "/": f"<title>One</title><p id=p>{WORDS}</p><a id=link href=/two>two</a>"
    "<video id=v src=/none.mp4 controls width=300 height=100></video><br><audio id=a src=/sound.wav controls></audio>"
    "<p><textarea id=t >hello</textarea>",
    "/two": "<title>Two</title>two",
    "/sound.wav": ("audio/wav", sound()),  # (the disabled buttons of one that cannot play give no menu)
}


class ContextMenusTest(SurfTest):
    pages = PAGES

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))

    def pick(self, selector, action):
        self.surf.press(self.page, selector, 3)
        self.surf.menu(action)

    def another(self, action):
        """A link opened in another window, closed again."""
        surf = self.surf
        self.pick("#link", action)
        until("the window", lambda: len(surf.windows()) == 2 and "Two" in surf.tabs())
        surf.keys("Ctrl+w")
        until("one window", lambda: len(surf.windows()) == 1)

    def test_a_link_in_a_new_window(self):
        self.another("ctx.link-window")

    def test_a_link_in_a_private_window(self):
        self.another("ctx.link-private")

    def test_the_selection(self):
        surf = self.surf
        surf.set(search_engine="other", search_url=self.web.url("/two?q=%s"))
        self.page.js("getSelection().selectAllChildren(document.querySelector('#p')); 0")
        self.pick("#p", "ctx.copy")
        self.pick("#p", "ctx.search")
        until("the search", lambda: any("some" in t["url"] for t in surf.targets("page")))
        surf.keys("Ctrl+w")
        until("one tab", lambda: len(surf.tabs()) == 1)

    def test_the_page(self):
        surf = self.surf
        self.page.js("document.body.style.height = '900px'; document.body.id = 'b'; 0")
        self.pick("html", "ctx.page-select-all")
        until("it selected", lambda: "two" in self.page.js("String(getSelection())"))
        self.page.js("getSelection().removeAllRanges(); 0")
        self.pick("html", "ctx.bookmark")
        surf.keys("Esc")
        self.pick("html", "ctx.print")
        until("the print dialog", lambda: len(surf.windows()) > 1 or surf.all("Print", "dialog"))
        surf.keys("Esc")
        until("it closed", lambda: len(surf.windows()) == 1)

    def test_saving(self):
        surf = self.surf
        surf.set(download_folder=surf.path("Downloads"), download_ask=False)
        self.pick("#link", "ctx.link-save")
        self.pick("#a", "ctx.media-save")
        until("both", lambda: {"/two", "/sound.wav"} <= {p for _, p in self.web.requests})
        surf.keys("Esc")
        surf.press(self.page, "html", 3)
        surf.menu("ctx.save-page", close=False)
        surf.fields("Name:")
        surf.keys("Esc")
        until("it closed", lambda: len(surf.windows()) == 1)

    def test_undo(self):
        surf = self.surf
        value = lambda: self.page.js("t.value")  # noqa: E731
        surf.press(self.page, "#t")
        surf.keys("End")
        surf.type("X")
        until("it typed", lambda: value() == "helloX")
        self.pick("#t", "ctx.undo")
        until("it undone", lambda: value() == "hello")
        self.pick("#t", "ctx.redo")
        until("it done again", lambda: value() == "helloX")
        self.pick("#t", "ctx.select-all")
        self.pick("#t", "ctx.delete")
        until("nothing", lambda: value() == "")

    def test_media(self):
        self.pick("#a", "ctx.media-copy")
        self.pick("#v", "ctx.media-copy")
