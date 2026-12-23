"""What was asked and answered by nobody (the page or its tab went away), and
tabs in ways that are rarely taken."""

import os
import time

from surf import SurfTest, own_cef, until
from test_groups import Tabs

OPENED = {
    "/": "<title>First</title><p>one",
    "/other": "<title>Other</title><p>two",
    "/secret": (401, {"www-authenticate": 'Basic realm="club"'}, "<title>No</title>"),
}
ASK = """window.done = 0; const sound = () => navigator.mediaDevices.getUserMedia({audio: true}), fonts = () => queryLocalFonts(),
  ask = what => what().catch(() => 0).then(() => done++); """


@own_cef
class NobodyAnswersTest(SurfTest):
    pages = OPENED
    flags = "use-fake-device-for-media-stream"  # (without a microphone nothing is asked)

    def beside(self, host="localhost"):
        """A second tab, whose page is about to ask something (answers are
        kept: each test asks for another site)."""
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        page = surf.go(self.web.url("/other", host))
        # (Chromium refuses the fonts to a page that is not in view yet, without asking)
        until("the page in view", lambda: page.js("document.visibilityState") == "visible")
        return page

    def test_a_closed_tabs_dialog(self):
        surf = self.surf
        self.beside().js("setTimeout(() => alert('anyone there'), 0); 0")
        surf.containing("anyone there")
        surf.do("win.close-tab")
        until("the question to go", lambda: not surf.all(lambda n: "anyone there" in n))
        until("the first tab", lambda: surf.tabs() == ["First"])


@own_cef
class PageLeavesTest(NobodyAnswersTest):
    test_a_closed_tabs_dialog = None

    def test_a_sign_in_of_a_page_that_left(self):
        surf = self.surf
        page = self.beside()
        page.js("fetch('/secret'); setTimeout(() => location = '/', 4000); 0")
        surf.containing("Sign In to")
        until("the question to go", lambda: not surf.all(lambda n: n.startswith("Sign In to")))
        surf.do("win.close-tab")

    def test_the_microphone_of_a_page_that_left(self):
        """One question is shown and one waits for it: both go (else the
        next page is in view when the microphone is allowed)."""
        surf = self.surf
        page = self.beside()
        page.js(ASK + "ask(sound); ask(sound); setTimeout(() => location = '/', 5000); 0", gesture=True)
        surf.containing("microphone")
        until("the next page", lambda: surf.tabs() == ["First", "First"])
        until("both to go", lambda: not surf.all(lambda n: "microphone" in n))
        time.sleep(1)
        self.assertFalse(surf.all("Allow", "button"))
        surf.do("win.close-tab")

    def test_one_after_the_other(self):
        surf = self.surf
        page = self.beside("127.0.0.1")
        page.js(ASK + "ask(sound); ask(fonts); 0", gesture=True)
        for n in (1, 2):
            surf.click("Block", "button")
            until("the answer", lambda n=n: page.js("done") == n)
            time.sleep(1)
        surf.do("win.close-tab")


@own_cef
class NeverShownTest(NobodyAnswersTest):
    """A tab behind another asks, and closes: later questions were never
    shown any more."""

    test_a_closed_tabs_dialog = None

    def test_others_are_asked(self):
        surf = self.surf
        behind = self.beside()
        surf.keys("Ctrl+Tab")
        for ask, host in (("sound", "localhost"), ("fonts", "127.0.0.1")):
            with self.subTest(ask):
                behind.js(ASK + f"ask({ask}); 0", gesture=True)
                time.sleep(1)
                behind.js("setTimeout(() => close(), 0); 0") if ask == "fonts" else behind.js("location = '/other?2'; 0")
                time.sleep(2)
                front = surf.go(self.web.url("/", host))
                front.js(ASK + "ask(sound); 0", gesture=True)
                surf.containing("microphone")
                surf.click("Block", "button")
                until("the answer", lambda f=front: f.js("done") == 1)


@own_cef
class PatienceTest(SurfTest):
    # (a hung page is asked about after 15 s, and again)
    pages = {"/": "<title>Slow</title><button id=b onclick='const t = Date.now() + 50000; while (Date.now() < t);'>go</button>"}

    def test_it_comes_back(self):
        """Wait, asked again, and the page answers by itself."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#b")
        page.close()  # (Chromium waits for ever for a page with DevTools)
        time.sleep(1)
        surf.input.click(640, 500)
        surf.keys("a")
        surf.find("Stop Page", "button", wait=60)
        surf.click("Wait", "button")
        until("the question to go", lambda: not surf.all("Stop Page", "button"))
        surf.find("Stop Page", "button", wait=60)
        surf.page(self.web.url("/"), wait=60)
        until("no question", lambda: not surf.all("Stop Page", "button"))


class ShutGroupsTest(Tabs):
    """Tabs of collapsed groups, which are not in the strip."""

    def shut(self, tab, name):
        self.group(tab, name)
        self.chip(name)
        self.surf.find(name + " · 1", "button")

    def test_a_page_in_it_closes_itself(self):
        surf = self.surf
        surf.press(surf.page(self.web.url("/3")), "#new")
        until("the new tab", lambda: "Tab 4" in surf.tabs())
        page = surf.page(self.web.url("/4"))
        self.shut("Tab 4", "Work")
        page.js("setTimeout(() => close(), 100); 0")
        surf.gone("Work · 1", "button")
        self.assertEqual(surf.tabs(), ["Tab 1", "Tab 2", "Tab 3"])

    def test_the_last_open_tab_goes(self):
        surf = self.surf
        self.shut("Tab 2", "Work")
        for left in (1, 0):
            surf.keys("Ctrl+w")
            time.sleep(1)
        until("the group's tab", lambda: surf.tabs() == ["Tab 2"])


class OpenedAgainTest(Tabs):
    def test_closed_and_opened_in_its_group(self):
        surf = self.surf
        self.group("Tab 2", "Work")
        self.on("Tab 2", "tab.duplicate")
        until("two of them", lambda: surf.tabs().count("Tab 2") == 2)
        surf.keys("Ctrl+w")
        until("one of them", lambda: surf.tabs().count("Tab 2") == 1)
        surf.keys("Ctrl+Shift+t")
        until("two again", lambda: surf.tabs().count("Tab 2") == 2)
        self.chip("Work")
        surf.find("Work · 2", "button")
        self.chip("Work · 2")

    def test_pinned_tabs(self):
        surf = self.surf
        self.group("Tab 1", "Work")
        self.on("Tab 1", "tab.pin")
        surf.gone("Work", "button")  # (a pinned tab is in no group, and has no name)
        until("it pinned", lambda: surf.tabs() == ["", "Tab 2", "Tab 3"])
        surf.point(surf.find("", "page tab"))
        surf.keys("Ctrl+w")
        until("it closed", lambda: surf.tabs() == ["Tab 2", "Tab 3"])
        surf.keys("Ctrl+Shift+t")
        until("it again, pinned", lambda: surf.tabs() == ["", "Tab 2", "Tab 3"])
        self.on("", "tab.group-new")  # (in a group it is not)
        until("it with its name", lambda: sorted(surf.tabs()) == ["Tab 1", "Tab 2", "Tab 3"])
        surf.keys("Esc")


class ManyClosedTest(Tabs):
    def setUp(self):
        self.surf.go(self.web.url("/1"))

    def test_only_the_last_are_kept(self):
        surf = self.surf
        for n in range(27):
            surf.keys("Ctrl+t")
            until("a new tab", lambda: len(surf.tabs()) == 2)
            surf.keys("Ctrl+w")
            until("it closed", lambda: len(surf.tabs()) == 1)


class RememberedWindowTest(SurfTest):
    settings = {"startup": "last-tabs"}
    pages = OPENED

    def test_a_large_window_and_links_beside_the_tabs(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.window.act("window.toggle-maximized")
        time.sleep(2)
        surf.restart(self.web.url("/other"))
        until("both", lambda: sorted(surf.tabs()) == ["First", "Other"])

    def test_pages_from_lists(self):
        """History and Passwords open pages in the window they are over."""
        surf = self.surf
        surf.restart(self.web.url("/other"))
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+h")
        dialog = surf.dialog("History")
        row = until("the page", lambda: dialog.all("Other"))[0]
        time.sleep(1)
        surf.point(row, dy=8)
        surf.gone("History", "dialog")
        surf.page(self.web.url("/other"))


class StaysTest(SurfTest):
    """Tabs and windows whose page asks before it closes."""

    settings = {"startup": "last-tabs"}
    pages = {
        "/": "<title>Typed</title><textarea id=t></textarea><script>onbeforeunload = e => e.preventDefault()</script>",
        "/two": "<title>Two</title>",
    }

    def typed(self):
        page = self.surf.go(self.web.url("/"))
        self.surf.press(page, "#t")
        self.surf.type("abc")
        until("the text", lambda: self.text(page) == "abc")
        return page

    def text(self, page):
        return page.js("document.querySelector('#t').value")

    def answer(self, button):
        self.surf.answer("Changes you made", button)
        time.sleep(0.7)

    def test_1_a_tab(self):
        surf = self.surf
        page = self.typed()
        for _ in range(2):  # (it can be closed again)
            surf.keys("Ctrl+w")
            self.answer("Cancel")
            self.assertEqual((surf.tabs(), self.text(page)), (["Typed"], "abc"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/two"))
        # from behind another tab: it comes in front with its question
        surf.point(surf.find("Two", "page tab"), 3)
        until("its menu", lambda: surf.all(role="menu"))
        surf.keys("Esc")
        until("the menu to close", lambda: not surf.all(role="menu"))
        surf.do("tab.close-others")
        self.answer("Cancel")
        self.assertTrue(surf.window.name.startswith("Typed"))
        surf.keys("Ctrl+w")
        self.answer("Leave")
        until("the other", lambda: surf.tabs() == ["Two"])

    def test_2_a_window(self):
        surf = self.surf
        surf.keys("Ctrl+t")
        page = self.typed()
        surf.window.act("window.close")
        self.answer("Cancel")
        self.assertEqual((surf.tabs(), self.text(page)), (["Typed"], "abc"))
        # it is a window like any other again: it is kept, and gives back the tab that went
        file = os.path.join(surf.data, "session.json")
        until("it kept", lambda: self.web.url("/") in open(file).read())
        surf.keys("Ctrl+Shift+t")
        until("the other", lambda: sorted(surf.tabs()) == ["Two", "Typed"])

    def test_3_the_end_of_the_session(self):
        """Nobody is there to answer."""
        surf = self.surf
        self.typed()
        start = time.time()
        surf.restart()
        self.assertLess(time.time() - start, 15)
        until("its tabs", lambda: "Typed" in surf.tabs())
