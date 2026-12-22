"""What pages ask of the browser: dialogs, permissions, sign-ins, files."""

import base64
import os

from surf import SurfTest, own_cef, until

PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAoAAAAKCAIAAAACUFjqAAAAEklEQVR4nGP4z8CABzGMSjNgCQAnhT8BfXFvUgAAAABJRU5ErkJggg=="
)


def protected(request):
    if request.headers.get("authorization") == "Basic " + base64.b64encode(b"ann:secret").decode():
        return "<title>Welcome</title>"
    return 401, {"www-authenticate": 'Basic realm="club"'}, "<title>No</title>"


PAGES = {
    "/": "<title>Page</title><body><p id=p>some text here<p><a id=link href=/two>link</a><p>"
    "<img id=img src=/a.png width=80 height=80><p><input id=field value=words><input type=file id=file>",
    "/two": "<title>Two</title>",
    "/a.png": ("image/png", PNG),
    "/secret": protected,
    "/leave": "<title>Leave</title><script>onbeforeunload = e => { e.preventDefault(); return 'x' }</script><button>b",
    "/file.bin": (200, {"content-disposition": "attachment; filename=file.bin"}, ("application/x-thing", b"x" * 4000)),
}


class DialogsTest(SurfTest):
    pages = PAGES

    def ask(self, page, expression):
        page.js(f"setTimeout(() => {{ window.answer = String({expression}) }}, 0); 0")

    def test_alert_confirm_and_prompt(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.ask(page, "alert('hello there')")
        surf.answer("hello there", "OK")
        until("the alert's end", lambda: page.js("window.answer") == "undefined")
        for button, answer in (("Cancel", "false"), ("OK", "true")):
            self.ask(page, "confirm('sure?')")
            surf.answer("sure?", button)
            until(answer, lambda: page.js("window.answer") == answer)
        self.ask(page, "prompt('your name?', 'nobody')")
        surf.containing("your name?")
        surf.keys("Ctrl+a")
        surf.type("Ann")
        surf.click("OK", "button")
        until("the name", lambda: page.js("window.answer") == "Ann")

    def test_leaving_a_page_with_changes(self):
        surf = self.surf
        page = surf.go(self.web.url("/leave"))
        surf.press(page, "button")
        surf.enter(self.web.url("/two"))
        surf.answer("Changes you made", "Cancel")
        self.assertEqual(page.js("document.title"), "Leave")
        surf.enter(self.web.url("/two"))
        surf.answer("Changes you made", "Leave")
        surf.page(self.web.url("/two"))

    @own_cef
    def test_signing_in(self):
        surf = self.surf
        surf.enter(self.web.url("/secret"))
        surf.containing("Sign In to")
        surf.find("User Name", "text").write("ann")
        surf.fields("Password")[0].write("secret")
        surf.click("Sign In", "button")
        page = surf.page(self.web.url("/secret"))
        until("the page behind it", lambda: page.js("document.title") == "Welcome")


@own_cef
class PermissionsTest(SurfTest):
    pages = PAGES

    def request(self, page):
        page.js("Notification.requestPermission().then(r => { window.answer = r }); 0", gesture=True)

    def test_they_are_asked_for_and_kept(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.request(page)
        surf.answer("Show notifications", "Allow")
        until("the permission", lambda: page.js("window.answer") == "granted")
        page = surf.go(self.web.url("/", host="127.0.0.1"))
        self.request(page)
        surf.answer("Show notifications", "Block")
        until("the refusal", lambda: page.js("window.answer") == "denied")
        surf.go(self.web.url("/"))
        surf.click("Site Settings", "toggle button")
        surf.containing("notifications")
        surf.keys("Esc")


class ContextMenuTest(SurfTest):
    pages = PAGES

    def test_links_and_images(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#link", 3)
        surf.menu("ctx.link-tab")
        until("the link's tab", lambda: "Two" in surf.tabs())
        surf.press(page, "#link", 3)
        surf.menu("ctx.link-copy")
        surf.press(page, "#img", 3)
        surf.menu("ctx.image-copy")
        surf.press(page, "#img", 3)
        surf.menu("ctx.media-tab")
        surf.page(self.web.url("/a.png"))

    def test_editing(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        value = lambda: page.js("document.querySelector('#field').value")  # noqa: E731
        surf.press(page, "#field", 3)
        surf.menu("ctx.select-all")
        surf.press(page, "#field", 3)
        surf.menu("ctx.cut")
        until("the words to go", lambda: value() == "")
        surf.press(page, "#field", 3)
        surf.menu("ctx.paste")
        until("the words again", lambda: value() == "words")


class DownloadsTest(SurfTest):
    pages = PAGES

    def test_a_download(self):
        surf = self.surf
        surf.set(download_folder=surf.path("Downloads"))
        surf.go(self.web.url("/"))
        surf.enter(self.web.url("/file.bin"))
        file = surf.path("Downloads/file.bin")
        until("the file", lambda: os.path.exists(file) and os.path.getsize(file) == 4000)
        surf.keys("Esc")
        surf.keys("Ctrl+Shift+y")
        dialog = surf.dialog("Downloads")
        until("it in the list", lambda: dialog.all(lambda n: "file.bin" in n))
        surf.click("Clear List")
        surf.find("No Downloads")
        surf.close("Downloads")


class ErrorPagesTest(SurfTest):
    pages = PAGES

    def test_a_refused_connection(self):
        self.surf.enter("http://127.0.0.1:9/")
        self.surf.find(lambda n: n in ("Connection Refused", "Page Blocked", "Can’t Reach the Site", "Page Unavailable"))
        self.surf.click("Try Again")

    def test_a_missing_file(self):
        self.surf.go(self.web.url("/"))
        self.surf.enter("file:///no/such/file")
        self.surf.find("File Not Found")

    def test_a_crash(self):
        self.surf.go(self.web.url("/two"))
        self.surf.enter("chrome://crash")
        self.surf.find("This Page Crashed")
        self.surf.click("Reload", "button")
