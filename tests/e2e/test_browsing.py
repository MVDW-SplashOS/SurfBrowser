"""Pages, addresses, tabs and windows."""

import time

from surf import SurfTest, until

LINKS = """<title>Links</title><h1>Links</h1>
<p><a id=next href=/next>next</a> <a id=blank href=/next target=_blank>new tab</a>
<p><input id=field> <textarea id=area>some words</textarea>
<button id=button onclick="document.title='clicked'">button</button><div style=height:3000px></div>"""
PAGES = {"/": LINKS, "/untitled": "<p>no title", "/next": "<title>Next</title><p>the next page", "/other": "<title>Other</title><p>other"}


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


class BackMenuTest(SurfTest):
    """Right click on Back and Forward: the pages the tab was on."""

    pages = PAGES

    def rows(self, button):
        """The pages in its menu, from the top."""
        time.sleep(0.4)
        # (GTK leaves the toolbar's padding out of its place)
        x, y = self.surf.find(button, "button").spot()
        self.surf.input.click(x + 16, y + 16, 3)
        full = self.surf.find("Show Full History", "button")
        return [b.name for b in full.parent.children() if b.role == "button" and b.name != full.name]

    def test_the_pages(self):
        surf, url = self.surf, self.web.url
        for path in ("/", "/next", "/untitled", "/other"):
            surf.go(url(path))
        title = lambda name: until(name, lambda: surf.tabs()[0] == name)  # noqa: E731
        title("Other")
        there = [url("/untitled"), "Next", "Links"]
        self.assertEqual(self.rows("Back")[:3], there)
        # Escape closes it, and nothing happened
        surf.keys("Esc")
        surf.gone("Show Full History", "button")
        self.assertEqual(surf.tabs(), ["Other"])
        # over the pages between, which stay to go to
        self.rows("Back")
        surf.click("Links", "button")
        title("Links")
        surf.gone("Show Full History", "button")
        self.assertEqual(self.rows("Forward"), ["Next", url("/untitled"), "Other"])
        surf.click("Next", "button")
        title("Next")
        self.assertEqual(self.rows("Back")[0], "Links")
        surf.keys("Esc")
        surf.gone("Show Full History", "button")
        # the middle button: in a new tab
        # (places in a menu are its own: it hangs below the button)
        x, y = surf.find("Forward", "button").spot()
        self.rows("Forward")
        first, other = (surf.find(n, "button").spot()[1] for n in (url("/untitled"), "Other"))
        time.sleep(0.4)
        surf.input.click(x + 60, y + 16 + 34 + (other - first), 2)
        until("the new tab", lambda: surf.tabs() == ["Next", "Other"])
        surf.gone("Show Full History", "button")
        surf.keys("Ctrl+w")
        until("one tab", lambda: surf.tabs() == ["Next"])
        # and all of it
        self.rows("Back")
        surf.click("Show Full History", "button")
        surf.dialog("History")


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
