"""Passwords and cards in a keyring that asks before it opens."""

import os
import subprocess
import sys
import time

from surf import SurfTest, until

CARD = """<title>Pay</title><form action=/paid><input id=name autocomplete=cc-name name=a>
<input id=number autocomplete=cc-number name=b><input id=expires autocomplete=cc-exp name=c><button id=go>go</button></form>"""
LOGIN = """<title>Login</title><form action=/in method=post><input id=user name=user autocomplete=username>
<input id=pass name=pass type=password><button id=go>go</button></form>"""


class ClosedKeyringTest(SurfTest):
    pages = {"/pay": CARD, "/paid": "<title>Paid</title>", "/login": LOGIN, "/in": "<title>In</title>"}
    env = {"SURF_KEYRING": None}

    @classmethod
    def before(cls):
        fake = os.path.join(os.path.dirname(__file__), "fake_secrets.py")
        cls.keyring = subprocess.Popen([sys.executable, fake], stdin=subprocess.PIPE, text=True)
        cls.addClassCleanup(cls.keyring.wait)
        cls.addClassCleanup(cls.keyring.terminate)
        time.sleep(1)

    def say(self, word):
        self.keyring.stdin.write(word + "\n")
        self.keyring.stdin.flush()
        time.sleep(0.3)

    def pay(self, expires, number="4111111111111111"):
        page = self.surf.go(self.web.url("/pay"))
        for field, text in (("name", "Ann"), ("number", number), ("expires", expires)):
            self.surf.press(page, "#" + field)
            self.surf.keys("Esc")
            self.surf.type(text)
        self.surf.press(page, "#go")
        self.surf.page(self.web.url("/paid"))

    def test_1_a_card(self):
        surf = self.surf
        self.say("no")
        self.pay("1239")
        surf.answer("Save This Payment Card?", "Save")
        surf.answer("Could Not Save the Card", "Close")
        self.say("yes")
        time.sleep(10)  # (the same again at once is not asked about)
        self.pay("1239")
        surf.answer("Save This Payment Card?", "Save")
        time.sleep(1)
        # the same one: nothing to ask; a new date: to be updated
        time.sleep(10)
        self.pay("1239")
        time.sleep(2)
        self.assertFalse(surf.all(lambda n: "This Payment Card?" in n))
        self.pay("1140")
        surf.answer("Update This Payment Card?", "Save")
        time.sleep(1)
        page = surf.go(self.web.url("/pay"))
        surf.press(page, "#number")
        until("the card", lambda: surf.all(lambda n: "1111" in n, "button"))[0].click()
        until("it filled in", lambda: page.js("number.value") == "4111111111111111")

    def test_2_a_password(self):
        surf = self.surf
        page = surf.go(self.web.url("/login"))
        for field, text in (("user", "ann"), ("pass", "Long-Secret-77")):
            surf.press(page, "#" + field)
            surf.type(text)
        surf.press(page, "#go")
        surf.click("Save", "button")
        time.sleep(1)
        page = surf.go(self.web.url("/login"))
        surf.press(page, "#user")
        surf.click("ann", "button")
        until("it filled in", lambda: page.js("pass.value") == "Long-Secret-77")

    def test_2_it_fails(self):
        """Each thing says so, and works again after."""
        surf = self.surf
        self.say("break")
        page = surf.go(self.web.url("/login"))
        surf.press(page, "#user")
        surf.click("ann", "button")
        time.sleep(1)
        self.assertEqual(page.js("pass.value"), "")
        surf.keys("Esc")
        for field, text in (("user", "bob"), ("pass", "Other-Secret-78")):
            surf.press(page, "#" + field)
            surf.type(text)
        surf.press(page, "#go")
        surf.click("Save", "button")
        surf.answer("Could Not Save the Password", "Close")
        surf.do("win.passwords")
        dialog = surf.dialog("Passwords")
        with open(surf.path("more.csv"), "w") as f:
            f.write("name,url,username,password\na,https://a.example/,cid,first\n")
        surf.do("passwords.import", dialog)
        surf.choose_file(surf.path("more.csv"))
        surf.answer("Could Not Import the Passwords", "Close")
        surf.point(surf.find(lambda n: n.startswith("localhost"), "label"), dy=8)
        surf.answer("Could Not Read the Password", "Close")
        self.say("mend")
        for _ in range(2):
            surf.point(surf.find(lambda n: n.startswith("localhost"), "label"), dy=8)
            time.sleep(1)
        until("it can be changed", lambda: surf.fields("Password")[-1].enabled)
        self.say("break")
        surf.secret("Password", "changed")
        surf.keys("Enter")
        surf.answer("Could Not Save the Password", "Close")
        surf.point(surf.find(lambda n: n.startswith("localhost"), "label"), dy=8)
        surf.answer("Could Not Read the Password", "Close")
        surf.point(surf.find("Delete…"))
        surf.answer("Delete This Password?", "Delete")
        surf.answer("Could Not Delete the Password", "Close")
        self.say("mend")
        surf.close("Passwords")

    def test_3_closed_again(self):
        surf = self.surf
        self.say("lock")
        surf.restart()
        self.say("no")
        surf.do("win.passwords")
        time.sleep(1)
        surf.close("Passwords")
        self.say("yes")
        surf.do("win.passwords")
        until("the password", lambda: surf.all(lambda n: "ann" in n or "Unlock" in n))
        for b in surf.all(lambda n: "Unlock" in n, "button"):
            b.click()
        surf.containing("localhost")
        surf.close("Passwords")
        surf.do("win.forms")
        surf.point(surf.find(lambda n: "1111" in n, "list item"))
        surf.point(surf.find("Delete"))
        surf.gone(lambda n: "1111" in n)
        surf.close("Addresses and Cards")
