"""Pages as a screen reader sees them (AT-SPI), in Surf's own window."""

import time

from gi.repository import Atspi, GLib
from surf import SurfTest, Widget, own_cef, until

PAGES = {
    "/": """<title>Read Me</title><h1>The Heading</h1><p id=p>Some <b>bold</b> words</p>
<a href=/next>A Link</a><button onclick="live.textContent = 'It worked'">Do It</button>
<label>Your name <input id=name></label><div id=live aria-live=polite></div>
<table><tr><th>One</th><th>Two</th></tr><tr><td>1</td><td>2</td></tr></table>""",
    "/next": "<title>Next</title><h2>Another Page</h2>",
}


class Reading(SurfTest):
    pages = PAGES

    def inside(self, name, role):
        """In the page: below the document in Surf's window."""
        def look():
            for document in self.surf.window.all(role="document web", showing=False):
                found = document.all(name, role, showing=False)
                if found:
                    return found[0]
            return None

        return until(f"{role} {name}", look)


@own_cef
class ScreenReaderTest(Reading):
    env = {"SURF_ACCESSIBILITY": "1"}

    def test_a_page(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.inside("The Heading", "heading")
        self.inside("One", "column header")
        # up from the page to the window
        node = self.inside("A Link", "link")
        above = []
        while node.node and len(above) < 40:
            above.append(node.role)
            node = node.parent
        self.assertIn("frame", above)
        # what is typed can be read
        surf.press(page, "#name")
        surf.type("Ann")
        field = self.inside("Your name", "entry")
        until("the text", lambda: field.text == "Ann")
        self.assertTrue(field.has(Atspi.StateType.FOCUSED))
        # what it says when something happens
        self.inside("Do It", "button").act("press")
        until("the page's answer", lambda: page.js("live.textContent") == "It worked")
        self.inside("A Link", "link").act("jump")
        surf.page(self.web.url("/next"))
        self.inside("Another Page", "heading")
        self.assertFalse(surf.window.all("The Heading", "heading", showing=False))

    def listen(self, kind):
        """What the page tells a screen reader from now on."""
        heard = []
        listener = Atspi.EventListener.new(
            lambda event: heard.append((event.source.get_name(), event.detail1, event.any_data))
        )
        listener.register(kind)
        self.addCleanup(listener.deregister, kind)

        def now():
            while GLib.MainContext.default().iteration(False):
                pass
            return heard

        return now

    def test_for_orca(self):
        """What Orca needs to treat a page as one, and to say what changes."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        # (by this it knows a web page of Chromium's)
        link = self.inside("A Link", "link")
        self.assertEqual(link.node.get_attributes().get("toolkit"), "Chromium")

        heard = self.listen("object:announcement")
        said = lambda: [text for _, _, text in heard()]
        page.js("live.textContent = 'It worked'")
        until("the live message", lambda: "It worked" in said())
        page.js("document.querySelector('h1').textContent = 'Quiet'")
        self.inside("Quiet", "heading")
        self.assertNotIn("Quiet", said())

        # back in the page, it hears what has the keyboard there
        page.js("document.querySelector('a').focus()")
        until("the focus", lambda: link.has(Atspi.StateType.FOCUSED))
        surf.keys("Ctrl+t")
        time.sleep(1)
        focus = self.listen("object:state-changed:focused")
        surf.keys("Ctrl+w")
        until("the focus again", lambda: ("A Link", 1) in [f[:2] for f in focus()])

    def test_menus_over_the_page(self):
        """They hang from the page's widget, next to the page."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.inside("The Heading", "heading")
        surf.press(page, "#name", 3)
        surf.menu("ctx.paste")
        self.inside("The Heading", "heading")

    def test_tabs_and_windows(self):
        surf = self.surf
        for _ in range(3):
            surf.keys("Ctrl+t")
            surf.go(self.web.url("/"))
            self.inside("The Heading", "heading")
            surf.keys("Ctrl+w")
            time.sleep(0.3)


@own_cef
class NobodyReadsTest(Reading):
    env = {"SURF_ACCESSIBILITY": "0"}

    def test_no_trees(self):
        self.surf.go(self.web.url("/"))
        time.sleep(1)
        self.assertFalse(self.surf.window.all(role="document web", showing=False))


class HiddenWindowTest(SurfTest):
    def test_asking_for_a_window_that_is_gone(self):
        """GTK crashed at this while Chromium's hidden window was on its list."""
        app = self.surf.app
        windows = app.node.get_child_count()
        for index in (windows, windows + 3):
            try:
                app.node.get_child_at_index(index)
            except GLib.Error:
                pass
        time.sleep(0.5)
        self.assertIsNone(self.surf.process.poll())
        self.assertTrue(self.surf.window)
