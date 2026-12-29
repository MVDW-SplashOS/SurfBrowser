"""The extensions menu: sorted by what each may do with the page in front."""

import hashlib
import json
import os
import time

from surf import Page, SurfTest, own_cef, until

BUTTON = {"action": {"default_title": "Its button"}}
EXTENSIONS = {
    "Everywhere": {**BUTTON, "host_permissions": ["<all_urls>"]},
    "Script Only": {"content_scripts": [{"matches": ["http://localhost/*"], "js": ["nothing.js"]}]},
    "When Used": {"action": {"default_popup": "popup.html"}, "permissions": ["activeTab", "scripting"]},
    "Elsewhere": {**BUTTON, "host_permissions": ["https://elsewhere.example/*"]},
    "Later": {**BUTTON, "options_page": "popup.html", "optional_host_permissions": ["*://*/*"]},
}
SECTIONS = ("Has Access", "Access Requested", "No Access")


def id_of(folder):
    """As Chromium names an unpacked extension."""
    return "".join(chr(ord("a") + int(c, 16)) for c in hashlib.sha256(folder.encode()).hexdigest()[:32])


@own_cef
class ExtensionsMenuTest(SurfTest):
    pages = {"/": "<title>Host</title><p>some text"}

    @classmethod
    def before(cls):
        entries, cls.ids = [], {}
        for name, more in EXTENSIONS.items():
            folder = os.path.realpath(cls.surf.path("extensions of the test")) + "/" + name
            os.makedirs(folder)
            manifest = {"manifest_version": 3, "name": name, "version": "1.0", **more}
            for file, text in (("manifest.json", json.dumps(manifest)), ("nothing.js", ""), ("popup.html", "<title>Its page</title>page")):
                with open(os.path.join(folder, file), "w") as f:
                    f.write(text)
            cls.ids[name] = id_of(folder)
            entries.append({"id": cls.ids[name], "path": folder, "enabled": True})
        root = os.path.join(cls.surf.data, "extensions")
        os.makedirs(root)
        with open(os.path.join(root, "registry.json"), "w") as f:
            json.dump({"extensions": entries}, f)

    def sections(self):
        """{section: its extensions}, from the menu, which closes again."""
        surf = self.surf
        surf.click("Extensions", "toggle button")
        surf.find("Manage Extensions", "button")
        time.sleep(0.5)
        found = {}
        for title in SECTIONS:
            for label in surf.all(title, "label"):
                there = label.parent.parent.all()
                found[title] = [name for name in EXTENSIONS if any(n.name == name for n in there)]
        surf.keys("Esc")
        surf.gone("Manage Extensions", "button")
        return found

    def test_1_by_the_page(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        self.assertEqual(
            self.sections(),
            {"Has Access": ["Everywhere", "Script Only"], "Access Requested": ["When Used"], "No Access": ["Elsewhere", "Later"]},
        )
        # no section without extensions, and the browser's pages are closed to all
        surf.go("chrome://version/")
        self.assertEqual(self.sections(), {"No Access": list(EXTENSIONS)})

    def test_2_given_later(self):
        surf = self.surf
        surf.enter(f"chrome-extension://{self.ids['Later']}/popup.html")
        page = Page(until("its page", lambda: [t for t in surf.targets() if self.ids["Later"] in t["url"]])[0])
        page.js("void chrome.permissions.request({origins: ['http://localhost/*']})", gesture=True)
        surf.answer("“Later” Wants More Permissions", "Allow")
        until("it to have them", lambda: page.js("chrome.permissions.contains({origins: ['http://localhost/*']})"))
        surf.go(self.web.url("/"))
        until("it in the menu", lambda: "Later" in self.sections()["Has Access"], 30)

    def test_3_use_and_pin(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.click("Extensions", "toggle button")
        time.sleep(0.5)
        surf.click("When Used", "button")
        until("its popup", lambda: any(t["url"].endswith("/popup.html") for t in surf.targets("other") + surf.targets()))
        surf.keys("Esc")
        time.sleep(0.5)
        surf.click("Extensions", "toggle button")
        surf.click("Pin to Toolbar")
        surf.find("Its button", "button")
        surf.click("Extensions", "toggle button")
        surf.find("Unpin")
        surf.keys("Esc")
