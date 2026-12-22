"""What a page asks for while the user is elsewhere, again and at the same
time: sign-ins of the server, the camera, and passwords in two steps."""

import base64
import time

from surf import SurfTest, own_cef, until


def club(realm, password):
    """A page for who knows the password of `realm`."""
    right = "Basic " + base64.b64encode(f"ann:{password}".encode()).decode()

    def page(request):
        if request.headers.get("authorization") == right:
            return f"<title>In {realm}</title>welcome"
        return 401, {"www-authenticate": f'Basic realm="{realm}"'}, "<title>No</title>"

    return page


@own_cef
class ServerSignInTest(SurfTest):
    pages = {
        "/": "<title>Outside</title>hello",
        "/wrong": club("wrong", "right"),
        "/saved": club("saved", "Long-Secret-77"),
        "/left": club("left", "x"),
        "/parts": "<title>Parts</title><iframe src=/part/1></iframe><iframe src=/part/2></iframe>",
        "/part/1": club("parts", "both"),
        "/part/2": club("parts", "both"),
        "/behind": club("behind", "x"),
    }

    def fill(self, name, password):
        surf = self.surf
        surf.containing("asks for a user name and password")
        surf.fields("Username")[-1].write(name)
        surf.fields("Password")[-1].write(password)
        surf.click("Sign In", "button")

    def test_a_wrong_password(self):
        surf = self.surf
        surf.enter(self.web.url("/wrong"))
        self.fill("ann", "wrong")
        surf.containing("was not right")
        self.fill("ann", "right")
        until("the page", lambda: "In wrong" in surf.tabs())
        surf.answer("Password for", "Not Now")

    def test_a_saved_one(self):
        surf = self.surf
        surf.enter(self.web.url("/saved"))
        self.fill("ann", "Long-Secret-77")
        until("the page", lambda: "In saved" in surf.tabs())
        surf.answer("Password for", "Save")
        time.sleep(1)
        surf.restart()
        surf.enter(self.web.url("/saved"))
        surf.containing("asks for a user name and password")
        until("the name filled in", lambda: surf.fields("Username")[-1].text == "ann")
        surf.click("Sign In", "button")
        until("the page", lambda: "In saved" in surf.tabs())

    def test_one_dialog_for_a_pages_parts(self):
        surf = self.surf
        surf.enter(self.web.url("/parts"))
        self.fill("ann", "both")
        until("both", lambda: sum(p == "/part/1" or p == "/part/2" for _, p in self.web.requests) >= 4)
        time.sleep(1)
        self.assertFalse(surf.all(lambda n: "asks for a user name" in n))
        if surf.all(lambda n: "Password for" in n):
            surf.answer("Password for", "Not Now")

    def test_refusing(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        page.js("setTimeout(() => location.href = '/left', 100); 0")
        surf.containing("asks for a user name and password")
        surf.click("Cancel", "button")
        surf.gone(lambda n: "asks for a user name" in n)

    def test_behind_another_tab(self):
        """It waits until its tab is shown."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        page.js("setTimeout(() => location.href = '/behind', 2500); 0")
        surf.keys("Ctrl+t")
        time.sleep(4)
        self.assertFalse(surf.all(lambda n: "asks for a user name" in n))
        surf.keys("Ctrl+w")
        surf.containing("asks for a user name and password")
        surf.click("Cancel", "button")
        surf.gone(lambda n: "asks for a user name" in n)


CAMERA = """<title>Camera</title><script>result = ''
ask = () => navigator.mediaDevices.getUserMedia({video: true, audio: true}).then(() => result = 'yes', e => result = e.name)
</script>"""


@own_cef
class CameraTest(SurfTest):
    pages = {"/": CAMERA, "/other": "<title>Other</title>"}
    flags = "use-fake-device-for-media-stream"

    def ask(self, page):
        page.js("result = ''; ask(); 0", gesture=True)

    def test_an_answer_is_kept(self):
        surf = self.surf
        for host, button, result in (("localhost", "Allow", "yes"), ("127.0.0.1", "Block", "NotAllowedError")):
            with self.subTest(button):
                page = surf.go(self.web.url("/", host=host))
                self.ask(page)
                surf.answer("wants to:", button)
                until("the answer", lambda: page.js("result") == result)
                self.ask(page)
                until("it without a question", lambda: page.js("result") == result)

    def test_escape_asks_again_and_leaving_takes_it_back(self):
        surf = self.surf
        page = surf.go(self.web.url("/", host="a.localhost"))
        self.ask(page)
        surf.containing("wants to:")
        surf.keys("Esc")
        until("the refusal", lambda: page.js("result") == "NotAllowedError")
        self.ask(page)
        surf.containing("wants to:")
        page.js("location.href = '/other'; 0")
        surf.gone("wants to:")


NAME = """<title>Name</title><form action=/password method=post><input id=user name=user autocomplete=username>
<button id=go>go</button></form>"""
PASSWORD = """<title>Password</title><form action=/in method=post><input id=pass name=pass type=password><button id=go>go</button></form>"""
STAYS = """<title>Stays</title><form id=f onsubmit="event.preventDefault(); setTimeout(() => f.remove(), 300)">
<input id=user name=user autocomplete=username><input id=pass type=password><button id=go>go</button></form>"""


class TwoStepsTest(SurfTest):
    pages = {"/name": NAME, "/password": PASSWORD, "/in": "<title>In</title>", "/stays": STAYS,
             "/again": PASSWORD.replace("/in", "/again")}  # fmt: skip

    def type(self, page, field, text):
        self.surf.press(page, field)
        self.surf.type(text)

    def test_1_the_name_first(self):
        surf = self.surf
        page = surf.go(self.web.url("/name"))
        self.type(page, "#user", "ann")
        surf.press(page, "#go")
        page = surf.page(self.web.url("/password"))
        self.type(page, "#pass", "secret1")
        surf.press(page, "#go")
        surf.containing("Password for")
        self.assertEqual(surf.fields("Username")[-1].text, "ann")
        surf.answer("Password for", "Not Now")

    def test_2_asked_again(self):
        """That password was wrong: it is not saved."""
        surf = self.surf
        page = surf.go(self.web.url("/again"))
        self.type(page, "#pass", "secret2")
        surf.press(page, "#go")
        time.sleep(3)
        self.assertFalse(surf.all(lambda n: "Password for" in n))

    def test_3_the_form_goes_without_a_new_page(self):
        surf = self.surf
        page = surf.go(self.web.url("/stays"))
        self.type(page, "#user", "bob")
        self.type(page, "#pass", "secret3")
        surf.press(page, "#go")
        surf.answer("Password for", "Never for This Site")
        # and that is kept
        page = surf.go(self.web.url("/stays"))
        self.type(page, "#user", "bob")
        self.type(page, "#pass", "secret3")
        surf.press(page, "#go")
        time.sleep(3)
        self.assertFalse(surf.all(lambda n: "Password for" in n))
