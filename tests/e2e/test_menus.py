"""Everything in the window's menus, and removing what was added."""

import os
import time

from surf import SurfTest, own_cef, until

PIXEL = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f0005000"
    "1ffa2a5d5b30000000049454e44ae426082"
)
PAGES = {
    "/": "<title>First</title><body style='height:3000px'><p id=p class=x>text</p><img src=/a.png>"
    "<script src=/a.js></script><script>console.table([{a: 1}]); console.dir({b: [1, 2]}); console.error(new Error('e'))</script>",
    "/two": "<title>Second</title>",
    "/a.png": ("image/png", PIXEL),
    "/a.js": ("text/javascript", "window.loaded = 1"),
}


class ActionsTest(SurfTest):
    """Each named action once: none may crash, hang or stop the window."""

    pages = PAGES
    LEAVE = {
        # (these end the window, or start other programs)
        "win.close", "win.close-window", "win.report", "win.import", "win.install-app", "win.app-uninstall", "win.app-in-browser",
        "win.print", "win.save-page",
    }  # fmt: skip

    PART = 0  # (of three, at the same time)

    def test_all(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+t")
        surf.go(self.web.url("/two"))
        names = sorted({a for a in surf.window.actions() if a.startswith("win.")} - self.LEAVE)
        self.assertGreater(len(names), 30)
        for name in names[self.PART :: 3]:
            with self.subTest(name):
                if name in surf.window.actions():
                    surf.do(name)
                    time.sleep(0.25)
                    surf.keys("Esc")
                    self.tearDown()
                self.assertIsNone(surf.process.poll())
                self.assertTrue(surf.windows())


class MoreActionsTest(ActionsTest):
    PART = 1


class OtherActionsTest(ActionsTest):
    PART = 2


class ClearSiteTest(SurfTest):
    pages = PAGES

    def test_from_site_settings(self):
        surf = self.surf
        page = surf.go(self.web.url("/", host="127.0.0.1"))
        page.js("document.cookie = 'a=1; max-age=9999'; localStorage.x = 1")
        surf.click(lambda n: n.startswith("Site Settings"), "toggle button")
        surf.find("Settings", "button")
        buttons = surf.all("Clear Cookies and Site Data…", "button")
        if not buttons:
            self.skipTest("needs Surf's own CEF")
        buttons[0].click()
        surf.containing("Clear the Data of")
        surf.click("Clear", "button")
        until("nothing kept", lambda: self.surf.page(self.web.url("/", host="127.0.0.1")).js("document.cookie") == "")


class BookmarkMenusTest(SurfTest):
    pages = PAGES

    def test_right_clicks(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.do("win.bookmarks-bar")
        surf.keys("Ctrl+d")
        surf.click("Done")
        time.sleep(0.8)
        file = os.path.join(surf.data, "bookmarks.json")
        mark = surf.find("First", "button")
        x, y = mark.spot()
        surf.input.click(x + 500, y, 3)  # the bar itself
        time.sleep(0.5)
        surf.menu("bar.new-folder")
        surf.fields("Name")[-1].write("Fresh")
        surf.click("Save", "button")
        until("the folder", lambda: "Fresh" in open(file).read())
        time.sleep(0.5)
        for action, done in (
            ("bm.tab", lambda: len(surf.tabs()) == 2),
            ("bm.window", lambda: len(surf.windows()) == 2),
            ("bm.private", lambda: len(surf.windows()) == 2 and surf.all("Private Window")),
            ("bm.edit", lambda: surf.fields("Name")),
        ):
            with self.subTest(action):
                surf.point(surf.windows()[0].all("First", "button")[0], 3)
                surf.menu(action, close=action == "bm.tab")
                until("what it does", done)
                if len(surf.windows()) == 2:
                    surf.windows()[-1].act("win.close-window")
                    until("the window to close", lambda: len(surf.windows()) == 1)
                    surf.keys("Esc")  # (the menu)
                    time.sleep(0.4)
        surf.keys("Esc")


class MoreDevToolsTest(SurfTest):
    pages = PAGES

    def test_requests_and_elements(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.keys("F12")
        surf.point(surf.find("Network", "page tab"))
        surf.click("Reload Page", "button")
        for name in ("/a.png", "/a.js"):
            surf.point(surf.containing(name, "list item"))
            surf.point(surf.find("Response", "page tab"))
            time.sleep(0.5)
        page.js("fetch('/none').catch(() => 0); 0")
        surf.containing("/none", "list item")
        surf.point(surf.find("Elements", "page tab"))
        surf.press(page, "#p", 3)
        surf.menu("ctx.inspect")
        time.sleep(0.8)
        page.js("document.querySelector('#p').setAttribute('data-new', '1'); document.body.append('more')")
        page.js("document.querySelector('#p').after(document.createElement('aside')); document.querySelector('img').remove()")
        time.sleep(0.5)
        for w in surf.window.tree():
            wanted = [a for a in w.actions() if a.startswith("el.")]
            if wanted:
                break
        surf.keys("F12")


class DeleteProfileTest(SurfTest):
    pages = PAGES

    def test_a_new_start(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        surf.click("Done")
        file = os.path.join(surf.data, "bookmarks.json")
        until("the bookmark", lambda: os.path.exists(file) and "First" in open(file).read())
        surf.do("win.settings")
        surf.dialog("Settings")
        time.sleep(0.5)
        surf.input.move(640, 450)
        for _ in range(80):  # to the end
            surf.input.button(5, 1)
            surf.input.button(5, 0)
        time.sleep(0.5)
        surf.point(surf.find("Delete Profile…", "button"))
        surf.answer("Delete Your Profile?", "Delete and Restart")
        until("it gone", lambda: not os.path.exists(file) or "First" not in open(file).read(), 30)
        until("a new window", lambda: surf.windows() and surf.targets(), 30)
        time.sleep(3)


class UninstallAppTest(SurfTest):
    pages = PAGES

    def test_again_and_away(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.do("win.install-app")
        surf.answer("Install as App?", "Install")
        folder = surf.path("data/applications")
        until("the app", lambda: os.path.isdir(folder) and any("app_" in f for f in os.listdir(folder)))
        time.sleep(2)
        app = next(w for w in surf.windows() if "win.app-uninstall" in w.actions())
        pages = len(surf.targets())
        app.act("win.app-in-browser")
        until("its page in a tab", lambda: len(surf.targets()) == pages + 1)
        app.act("win.app-uninstall")
        surf.click("Uninstall", "button")
        until("it gone", lambda: not any("app_" in f for f in os.listdir(folder)))


@own_cef
class RepeatedSignInTest(SurfTest):
    """A site that refuses the first name and password."""

    env = {"SURF_KEYRING": "none"}

    @staticmethod
    def guarded(request):
        import base64

        if request.headers.get("authorization") == "Basic " + base64.b64encode(b"ann:right").decode():
            return "<title>Inside</title>"
        return 401, {"www-authenticate": 'Basic realm="Club"'}, "no"

    def test_the_second_is_right(self):
        surf = self.surf
        self.web.pages["/"] = self.guarded
        surf.enter(self.web.url("/"))
        for word in ("wrong", "right"):
            surf.fields("Username")
            time.sleep(0.5)
            surf.type("ann")  # (it has the keyboard)
            surf.keys("Tab")
            surf.type(word)
            surf.click("Sign In", "button")
            time.sleep(1)
        until("the page", lambda: "Inside" in surf.tabs())
