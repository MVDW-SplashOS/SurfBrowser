"""Saved passwords, addresses and cards."""

import os
import time

from surf import SurfTest, until

LOGIN = """<title>Login</title><form action=/in method=post><input id=user name=user autocomplete=username>
<input id=pass name=pass type=password><button id=go>go</button></form>"""
ADDRESS = """<title>Address</title><form action=/in method=post>
<input id=name autocomplete=name><input id=street autocomplete=street-address>
<input id=city autocomplete=address-level2><input id=zip autocomplete=postal-code><button id=go>go</button></form>"""
CARD = """<title>Card</title><form action=/in method=post><input id=ccname autocomplete=cc-name>
<input id=number autocomplete=cc-number><input id=exp autocomplete=cc-exp><button id=go>go</button></form>"""
PAGES = {"/login": LOGIN, "/address": ADDRESS, "/card": CARD, "/in": "<title>In</title>"}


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

    def test_import(self):
        surf = self.surf
        file = surf.path("passwords.csv")
        with open(file, "w") as f:
            f.write("name,url,username,password,note\nx,https://x.example/login,eve,pw123,\n")
        surf.do("win.passwords")
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(file)
        surf.click("Close", "button") if surf.all(role="alert") else None
        surf.find("x.example")
        surf.close("Passwords")
        os.remove(file)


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

    def test_a_card(self):
        surf = self.surf
        surf.do("win.forms")
        surf.click("Add a Card")
        surf.find("Card Number")
        surf.click("Save", "button")  # (nothing in it)
        time.sleep(1)  # (GTK clicks a moment later)
        surf.fields("Card Number")[-1].write("4111 1111 1111 1111")
        surf.fields("Name on the Card")[-1].write("Ann Smith")
        surf.fields("Expires (MM/YY)")[-1].write("12/39")
        surf.click("Save", "button")
        surf.containing("1111")
        surf.close("Addresses and Cards")
