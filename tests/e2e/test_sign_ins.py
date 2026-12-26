"""Saved passwords, addresses and cards."""

import os
import subprocess
import sys
import time

from surf import Surf, SurfTest, Web, until

LOGIN = """<title>Login</title><form action=/in method=post><input id=user name=user autocomplete=username>
<input id=pass name=pass type=password><button id=go>go</button></form>"""
ADDRESS = """<title>Address</title><form action=/in method=post>
<input id=name autocomplete=name><input id=street autocomplete=street-address>
<input id=city autocomplete=address-level2><input id=zip autocomplete=postal-code><button id=go>go</button></form>"""
CARD = """<title>Card</title><form action=/in method=post><input id=ccname autocomplete=cc-name>
<input id=number autocomplete=cc-number><input id=exp autocomplete=cc-exp><button id=go>go</button></form>"""
# (time to fill it in before it has loaded; and it stays a while when sent)
SLOW = LOGIN.replace("Login", "Slow").replace("/in ", "/later ").replace("id=user", "id=user autofocus")
SLOW += "<img src=/late.png>"
PAGES = {"/login": LOGIN, "/slow": SLOW, "/address": ADDRESS, "/card": CARD, "/in": "<title>In</title>",
         "/late.png": lambda r: time.sleep(4) or "", "/later": lambda r: time.sleep(3) or "<title>In</title>"}  # fmt: skip


def value(page, field):
    return page.js(f"document.querySelector('{field}').value")


class PasswordsTest(SurfTest):
    pages = PAGES

    def sign_in(self, name, password, answer):
        surf = self.surf
        page = surf.go(self.web.url("/login"))
        surf.press(page, "#user")
        surf.type(name)
        surf.press(page, "#pass")
        surf.type(password)
        surf.press(page, "#go")
        surf.answer("Password for", answer)

    def test_saving_and_filling_in(self):
        surf = self.surf
        self.sign_in("ann", "secret1", "Save")
        self.sign_in("bob", "secret2", "Not Now")
        page = surf.go(self.web.url("/login"))
        surf.press(page, "#user")
        surf.click("ann", "button")
        until("the password", lambda: value(page, "#pass") == "secret1" and value(page, "#user") == "ann")

        self.sign_in("ann", "changed", "Update")
        surf.do("win.passwords")
        dialog = surf.dialog("Passwords")
        row = until("it in the list", lambda: dialog.all(lambda n: n.startswith("localhost")))[0]
        surf.point(row)
        surf.containing("Delete")
        surf.point(surf.find("Delete…"))
        surf.answer("Delete This Password?", "Delete")
        surf.gone(lambda n: n.startswith("localhost"), "list item")
        surf.close("Passwords")

    def test_right_after_the_page_loaded(self):
        """It says that it asks for a password a second after it loaded: not
        that it asks again."""
        surf = self.surf
        surf.enter(self.web.url("/slow"))
        until("the form", lambda: "Slow" in surf.tabs())
        time.sleep(1.5)
        surf.type("eve")
        surf.keys("Tab")
        surf.type("secret3")
        surf.page(self.web.url("/slow"))  # (once it has loaded)
        surf.keys("Enter")
        surf.answer("Password for", "Not Now")

    def test_import(self):
        surf = self.surf
        file = surf.path("passwords.csv")
        with open(file, "w") as f:
            f.write("name,url,username,password,note\nx,https://x.example/login,eve,pw123,\n")
        surf.do("win.passwords")
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(file)
        surf.answer("1 password imported.", "Close")
        surf.find("x.example")
        surf.close("Passwords")
        os.remove(file)


class OtherAddressTest(SurfTest):
    """A password of another address of the same site."""

    pages = {"https://secure.example/login": LOGIN, "https://secure.example/in": "<title>In</title>"}
    flags = "ignore-certificate-errors"

    def test_it_is_offered_with_where_it_is_from(self):
        surf = self.surf
        with open(surf.path("file.csv"), "w") as f:
            f.write("name,url,username,password\na,https://login.secure.example/,ann,first\n")
        surf.do("win.passwords")
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(surf.path("file.csv"))
        surf.answer("1 password imported", "Close")
        surf.close("Passwords")
        page = surf.go("https://secure.example/login")
        surf.press(page, "#user")
        surf.find("saved for login.secure.example")
        surf.click(lambda n: n.startswith("Manage Passwords"), "button")
        surf.close("Passwords")
        surf.press(page, "#pass")
        surf.press(page, "#user")
        surf.find("saved for login.secure.example")
        # (the list goes with its tab)
        surf.keys("Ctrl+t")
        surf.gone("saved for login.secure.example")
        surf.keys("Ctrl+w")
        # closed with the list open: it goes with the page
        for _ in range(3):
            page = surf.go("https://secure.example/login")
            surf.press(page, "#user")
            surf.find("saved for login.secure.example")
            surf.restart()


class ManagerTest(SurfTest):
    """The Passwords dialog: copying, changing, and files it cannot import."""

    pages = {**PAGES, "/sub": LOGIN}

    def load(self, text, name="file.csv"):
        surf = self.surf
        with open(surf.path(name), "w") as f:
            f.write(text)
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(surf.path(name))

    def test_all_of_it(self):
        surf = self.surf
        surf.do("win.passwords")
        self.load("name,url,username,password\na,https://a.example/,ann,first\nb,android://thing,bob,second\n")
        surf.answer("1 row was not for a website", "Close")
        surf.point(surf.find("a.example", "label"), dy=8)
        surf.click("Copy Username", "button")
        surf.click("Copy Password", "button")
        field = surf.fields("Password")[-1]
        until("it can be changed", lambda: field.enabled)
        surf.secret("Password", "changed")
        surf.keys("Enter")
        time.sleep(1)
        # (the list is made again: open it, shut it, open it)
        for _ in range(3):
            surf.point(surf.find("a.example", "label"), dy=8)
            time.sleep(1)
        surf.point(surf.find("Delete…"))
        surf.answer("Delete This Password?", "Cancel")
        surf.close("Passwords")
        kept = [os.path.join(d, f) for d, _, fs in os.walk(surf.data) for f in fs if "assword" in f]
        self.assertTrue([f for f in kept if b"changed" in open(f, "rb").read()], kept)

    def test_z_not_passwords(self):
        surf = self.surf
        surf.restart()
        surf.do("win.passwords")
        self.load("this,is,none\n1,2,3\n", "none.csv")
        surf.answer("No Passwords in This File", "Close")
        surf.close("Passwords")

    def test_switched_off(self):
        surf = self.surf
        surf.set(**{"save-passwords": False})
        page = surf.go(self.web.url("/login"))
        for field, text in (("#user", "ann"), ("#pass", "nothing")):
            surf.press(page, field)
            surf.type(text)
        surf.press(page, "#go")
        time.sleep(2)
        self.assertFalse(surf.all(lambda n: "Password for" in n))


class FormsTest(SurfTest):
    pages = PAGES
    fields = {"name": "Ann Smith", "street": "Main 1", "city": "Paris", "zip": "75001"}

    def fill(self, page, fields):
        for field, text in fields.items():
            self.surf.press(page, "#" + field)
            self.surf.type(text)
        self.surf.press(page, "#go")

    def test_an_address(self):
        surf = self.surf
        self.fill(surf.go(self.web.url("/address")), self.fields)
        surf.answer("Save This Address?", "Save")
        page = surf.go(self.web.url("/address"))
        surf.press(page, "#name")
        until("the address", lambda: surf.all(lambda n: "Ann Smith" in n, "button"))[0].click()
        until("it filled in", lambda: value(page, "#city") == "Paris" and value(page, "#zip") == "75001")
        surf.do("win.forms")
        dialog = surf.dialog("Addresses and Cards")
        surf.point(until("its row", lambda: dialog.all(lambda n: "Ann Smith" in n))[0])
        surf.find("City")
        surf.fields("City")[0].write("Lyon")
        surf.click("Save", "button")
        until("the new city", lambda: dialog.all(lambda n: "Lyon" in n))
        surf.close("Addresses and Cards")

    def test_an_address_by_hand(self):
        surf = self.surf
        surf.do("win.forms")
        surf.click("Add an Address", "button")
        surf.find("City")
        surf.click("Save", "button")
        surf.find("Fill in something first")
        surf.fields("Name")[-1].write("Bob Jones")
        surf.fields("Street and House Number")[-1].write("Side 2")
        surf.fields("Address, Second Line")[-1].write("Third floor")
        surf.click("Save", "button")
        surf.gone("Fill in something first")
        surf.point(until("its row", lambda: surf.all(lambda n: "Bob Jones" in n, "list item"))[0])
        surf.click("Cancel", "button")
        time.sleep(1)
        surf.point(surf.all(lambda n: "Bob Jones" in n, "list item")[0])
        surf.point(surf.find("Delete"))
        surf.gone(lambda n: "Bob Jones" in n)
        surf.close("Addresses and Cards")

    def test_a_card(self):
        surf = self.surf
        surf.do("win.forms")
        surf.click("Add a Card")
        surf.find("Card Number")
        surf.click("Save", "button")  # (nothing in it)
        time.sleep(1)  # (GTK clicks a moment later)
        surf.fields("Card Number")[-1].write("4111 1111 1111 1111")
        surf.fields("Name on the Card")[-1].write("Ann Smith")
        surf.click("Save", "button")
        surf.find("Enter the month and year, as 04/28")
        surf.fields("Expires (MM/YY)")[-1].write("12/39")
        surf.click("Save", "button")
        surf.containing("1111")
        surf.close("Addresses and Cards")


GOOGLE = """<title>Sign in - Google Accounts</title><form action=/in method=post>
<input id=user name=user><button id=go>Next</button></form>"""


GOOGLE_COOKIE = "SID=mail-too; Domain=.google.com; Path=/; Secure; HttpOnly"


class SignInWindowTest(SurfTest):
    """surf-browser --sign-in=FILE, for SplashOS Settings."""

    pages = {
        "https://accounts.google.com/ServiceLogin": GOOGLE,
        "https://accounts.google.com/in": (
            302, {"location": "https://www.youtube.com/signin?next=%2F", "set-cookie": GOOGLE_COOKIE}, "",
        ),
        "https://www.youtube.com/signin": (
            302, {"location": "/", "set-cookie": "LOGIN_INFO=me:1; Domain=.youtube.com; Path=/; Secure; HttpOnly"}, "",
        ),
        "https://www.youtube.com/": (
            200, {"set-cookie": "SAPISID=key; Domain=.youtube.com; Path=/; Secure; Max-Age=9000"}, "<title>YouTube</title>",
        ),
    }  # fmt: skip

    @classmethod
    def setUpClass(cls):
        cls.web = Web()
        cls.addClassCleanup(cls.web.close)
        cls.web.pages.update(cls.pages)

    @classmethod
    def tearDownClass(cls):
        pass

    def setUp(self):
        self.surf = Surf(web=self.web, flags="ignore-certificate-errors")
        self.addCleanup(self.surf.cleanup)

    def tearDown(self):
        bad = [line for line in self.surf.output().splitlines() if "panic: " in line or "CRITICAL" in line]
        self.assertEqual(bad, [])

    def test_signing_in(self):
        surf = self.surf
        file = surf.path("data", "accounts", "google.cookies")
        surf.start(f"--sign-in={file}")
        surf.find("https://accounts.google.com")
        page = surf.page("https://accounts.google.com/ServiceLogin")
        surf.press(page, "#user")
        surf.type("ann")
        surf.press(page, "#go")
        self.assertEqual(surf.process.wait(30), 0, surf.output()[-2000:])
        surf.process = None
        text = open(file).read()
        self.assertIn("#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tLOGIN_INFO\tme:1\n", text)
        self.assertIn("\tSAPISID\tkey\n", text)
        self.assertNotIn("mail-too", text)
        self.assertEqual(os.stat(file).st_mode & 0o777, 0o600)
        self.assertEqual(os.stat(os.path.dirname(file)).st_mode & 0o777, 0o700)
        self.assertFalse(os.path.exists(surf.path("cache", "surf-browser", "sign-in")))
        self.assertFalse(os.path.exists(os.path.join(surf.data, "profile")), "the person's own profile")

    def test_closing_it(self):
        surf = self.surf
        file = surf.path("data", "accounts", "google.cookies")
        surf.start(f"--sign-in={file}")
        surf.find("https://accounts.google.com")
        self.assertEqual(surf.stop(), 2, surf.output()[-2000:])
        self.assertFalse(os.path.exists(file))
        self.assertFalse(os.path.exists(surf.path("cache", "surf-browser", "sign-in")))


# stands in for SplashOS's Passwords app: says what it is asked
FAKE = """from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
xml = '<node><interface name="com.splashos.Passwords.Fields"><method name="Search"><arg type="s" direction="in"/><arg type="s" direction="in"/></method></interface></node>'
def called(_, sender, path, iface, method, args, invocation):
    print(*args.unpack(), flush=True)
    invocation.return_value(None)
bus.register_object("/com/splashos/Passwords/Fields", Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0], called, None, None)
Gio.bus_own_name_on_connection(bus, "com.splashos.Passwords", 0, None, None)
GLib.MainLoop().run()
"""


class PasswordsAppTest(SurfTest):
    """"Passwords…" in the menu of a field to sign in with."""

    env = {"SURF_TEST_PASSWORDS": "1"}
    pages = {"/login": LOGIN + "<input id=code placeholder='6-digit authentication code' maxlength=6><input id=other>"}

    @classmethod
    def before(cls):
        with open(cls.surf.path("asked"), "w") as out:
            fake = subprocess.Popen([sys.executable, "-c", FAKE], stdout=out)
        cls.addClassCleanup(fake.wait)
        cls.addClassCleanup(fake.terminate)
        time.sleep(1)

    def test_the_menu(self):
        surf = self.surf
        page = surf.go(self.web.url("/login"))
        asked = lambda: open(surf.path("asked")).read().split("\n")[:-1]  # noqa: E731
        origin = self.web.url("/login").removesuffix("/login")
        for i, (field, what) in enumerate([("#user", "both"), ("#pass", "password"), ("#code", "code")]):
            surf.press(page, field, 3)
            surf.menu("ctx.passwords")
            until(f"it asked for {field}", lambda: len(asked()) == i + 1)
            self.assertEqual(asked()[-1], f"{origin} {what}")
        # not at another field
        surf.press(page, "#other", 3)
        found = lambda: [w for top in surf.windows() for w in top.tree() if "ctx.paste" in w.actions()]  # noqa: E731
        menu = until("the menu", found)[0]
        self.assertNotIn("ctx.passwords", menu.actions())
