"""Page translation: the models come from Mozilla (here: the web server)."""

import hashlib
import json
import time

from surf import SurfTest, until

# in place of the translator: capitals, and an error for some text
WORKER = """onmessage = ({ data }) => {
  if (data.wasm) postMessage({ ready: true });
  else if (data.texts?.some(t => t.includes('erreur'))) postMessage({ job: data.job, error: 'it broke' });
  else if (data.texts) postMessage({ job: data.job, texts: data.texts.map(t => t.toUpperCase()) });
};"""
FILES = "https://firefox-settings-attachments.cdn.mozilla.net/"

SERVER = "https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/translations-models-v2/records"
FRENCH = "<html lang=fr><title>Page</title><p>" + "Le chat est sur la table et il regarde les oiseaux dans le jardin. " * 20


class TranslateTest(SurfTest):
    pages = {"/": FRENCH, "/two": FRENCH.replace("Page", "Autre")}

    def translate(self):
        """The button is there again once the new page's language is known;
        until then it can still be the last page's."""

        def opened():
            if not self.surf.all("Translate", "button"):
                self.surf.click("Translate This Page", "toggle button")
                time.sleep(1)
            return self.surf.all("Translate", "button")

        until("the question", opened)
        self.surf.click("Translate", "button")

    def test_1_no_server(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        self.translate()
        until("the request", lambda: any("translations-models" in u for _, u in self.web.requests))
        surf.keys("Esc")

    def test_2_a_damaged_model(self):
        surf = self.surf
        data = b"not a model"
        record = {
            "fromLang": "fr", "toLang": "en", "sourceLanguage": "fr", "targetLanguage": "en", "version": "9.0",
            "attachment": {"hash": hashlib.sha256(b"other").hexdigest(), "size": len(data), "filename": "x", "location": "x"},
        }  # fmt: skip
        records = [dict(record, fileType=t, name=t, id=t) for t in ("model", "lex", "vocab")]
        self.web.pages[SERVER] = ("application/json", json.dumps({"data": records}))
        self.web.pages["https://firefox-settings-attachments.cdn.mozilla.net/x"] = ("application/octet-stream", data)
        surf.go(self.web.url("/two"))
        self.translate()
        surf.keys("Esc")


def packed(data):
    """As zstd, not made smaller."""
    return b"\x28\xb5\x2f\xfd\x20" + bytes([len(data)]) + (len(data) << 3 | 1).to_bytes(3, "little") + data


class TranslatedTest(TranslateTest):
    """All of it, but for the translating itself."""

    pages = {
        "/": FRENCH, "/two": FRENCH.replace("Page", "Autre"), "/three": FRENCH.replace("chat", "erreur"),
        "/en": FRENCH.replace("lang=fr", "lang=en").split("Le chat")[0] + "The cat sat on the table and looked at the birds. " * 9,
    }  # fmt: skip

    @classmethod
    def before(cls):
        with open(cls.surf.path("worker.js"), "w") as f:
            f.write(WORKER)
        cls.surf.extra["SURF_TEST_TRANSLATOR"] = cls.surf.path("worker.js")
        records = []
        for ends in (("fr", "en"), ("en", "de")):
            for kind in ("model", "lex", "vocab"):
                data = f"{kind} {ends}".encode()
                name = f"{kind}.{ends[0]}{ends[1]}"
                cls.web.pages[FILES + name] = ("application/octet-stream", packed(data))
                records.append({
                    "sourceLanguage": ends[0], "targetLanguage": ends[1], "version": "2.1", "fileType": kind, "name": name,
                    "decompressedSize": len(data), "filter_expression": "",
                    "attachment": {"location": name, "hash": hashlib.sha256(packed(data)).hexdigest(), "size": len(packed(data))},
                })  # fmt: skip
        cls.web.pages[SERVER] = ("application/json", json.dumps({"data": records}))

    def open(self):
        """Its popover: also from the menu, for any page."""
        time.sleep(1)
        self.surf.do("win.translate")
        time.sleep(0.7)

    def text(self, page):
        return page.js("document.body.innerText")

    def test_1_no_server(self):
        """The first page: translated, and back."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.translate()
        until("capitals", lambda: "LE CHAT EST" in self.text(page))
        surf.keys("Esc")
        self.open()
        surf.find("This page is translated.")
        surf.click("Show Original", "button")
        until("the page as it was", lambda: "Le chat est" in self.text(page))
        surf.keys("Esc")

    def test_1b_its_button_opens_it_every_time(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        for _ in range(4):
            surf.click("Translate This Page", "toggle button")
            surf.find("From", "combo box")
            surf.keys("Esc")
            surf.gone("From", "combo box")
            time.sleep(0.5)

    def test_2_a_damaged_model(self):
        """The translator fails at a page."""
        surf = self.surf
        surf.go(self.web.url("/three"))
        self.translate()
        surf.containing("it broke")
        surf.keys("Esc")

    def test_3_always(self):
        surf = self.surf
        surf.go(self.web.url("/two"))
        self.open()
        surf.find("Always Translate French", "check box").click()
        until("it to be kept", lambda: surf.settings_now().get("translate-always") == "fr")
        surf.keys("Esc")
        page = surf.go(self.web.url("/"))
        until("capitals by itself", lambda: "LE CHAT EST" in self.text(page))
        self.assertIn("fr", surf.settings_now()["translate-always"])

    def test_4_by_way_of_english(self):
        """French to German takes two steps; to Dutch there is nothing."""
        surf = self.surf
        for language, says in (("German", "This page is translated."), ("Dutch", "no translation between")):
            surf.set(**{"translate-always": ""})
            page = surf.go(self.web.url("/two"))
            self.open()
            surf.point(surf.find("To", "combo box"))
            time.sleep(0.7)
            surf.type(language)
            time.sleep(1)
            surf.keys("Down")
            surf.keys("Enter")
            until(language, lambda: surf.all(language, "label"))
            time.sleep(0.5)
            surf.click("Translate", "button")
            surf.containing(says)
            surf.keys("Esc")
        self.assertTrue(page)
