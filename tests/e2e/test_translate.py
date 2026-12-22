"""Page translation: the models come from Mozilla (here: the web server)."""

import hashlib
import json
import time

from surf import SurfTest, until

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
