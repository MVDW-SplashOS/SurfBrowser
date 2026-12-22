"""Pages, addresses, tabs and windows."""

from surf import SurfTest, until

LINKS = """<title>Links</title><h1>Links</h1>
<p><a id=next href=/next>next</a> <a id=blank href=/next target=_blank>new tab</a>
<p><input id=field> <textarea id=area>some words</textarea>
<button id=button onclick="document.title='clicked'">button</button><div style=height:3000px></div>"""
PAGES = {"/": LINKS, "/next": "<title>Next</title><p>the next page", "/other": "<title>Other</title><p>other"}


class BrowsingTest(SurfTest):
    pages = PAGES

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))

    def test_an_address_opens_and_names_the_tab(self):
        self.assertEqual(self.page.js("document.title"), "Links")
        until("the tab's title", lambda: self.surf.tabs() == ["Links"])

    def test_back_forward_and_reload(self):
        self.surf.press(self.page, "#next")
        self.surf.page(self.web.url("/next"))
        self.surf.click("Back")
        self.surf.page(lambda u: u == self.web.url("/"))
        self.surf.keys("Alt+Right")
        page = self.surf.page(self.web.url("/next"))
        page.js("window.before = 1")
        for reload in ("Ctrl+r", "Ctrl+Shift+r"):
            self.surf.keys(reload)
            until("the page again", lambda: self.surf.page(self.web.url("/next")).js("window.before") is None)

    def test_the_mouse_and_keyboard_reach_the_page(self):
        self.surf.press(self.page, "#button")
        until("the click", lambda: self.page.js("document.title") == "clicked")
        self.surf.press(self.page, "#field")
        self.surf.type("Hello surf")
        until("the text", lambda: self.page.js("document.querySelector('#field').value") == "Hello surf")
        self.surf.press(self.page, "#area")
        self.surf.input.click(*self.surf.spot(self.page, "#area"), button=5, times=3)
        until("the scrolling", lambda: self.page.js("scrollY") > 0)

    def test_zoom(self):
        ratio = lambda: self.page.js("devicePixelRatio")  # noqa: E731
        normal = ratio()
        self.surf.keys("Ctrl+plus")
        until("zooming in", lambda: ratio() > normal)
        self.surf.keys("Ctrl+0")
        until("the normal zoom", lambda: ratio() == normal)
        self.surf.keys("Ctrl+minus")
        until("zooming out", lambda: ratio() < normal)
        self.surf.do("win.zoom-reset")
        until("the normal zoom", lambda: ratio() == normal)


class TabsTest(SurfTest):
    pages = PAGES

    def test_tabs(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#blank")
        until("the link's tab", lambda: surf.tabs() == ["Links", "Next"])
        surf.keys("Ctrl+w")
        until("one tab", lambda: surf.tabs() == ["Links"])
        surf.keys("Ctrl+Shift+t")
        until("the tab again", lambda: surf.tabs() == ["Links", "Next"])
        surf.keys("Ctrl+t")
        until("three tabs", lambda: len(surf.tabs()) == 3)
        surf.click("New Tab", "button")
        until("four tabs", lambda: len(surf.tabs()) == 4)

    def test_windows(self):
        surf = self.surf
        count = len([w for w in surf.windows() if "win.new-tab" in w.actions()])
        surf.app_do("new-window")
        until("a second window", lambda: len([w for w in surf.windows() if "win.new-tab" in w.actions()]) == count + 1)
