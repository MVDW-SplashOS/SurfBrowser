"""Pages as a screen reader sees them (AT-SPI), in Surf's own window."""

import time

from gi.repository import Atspi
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
