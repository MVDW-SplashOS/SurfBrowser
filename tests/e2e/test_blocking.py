"""Content blocking, dangerous sites, and HTTPS."""

import os

from surf import SurfTest, until

PAGES = {
    "/": "<title>Shop</title><div class=ad-banner>AD</div><p id=p>text</p><script src=/ads/track.js></script>",
    "/ads/track.js": ("text/javascript", "window.tracked = true"),
    "/custom/x.js": ("text/javascript", ""),
}


class BlockingTest(SurfTest):
    pages = PAGES
    env = {}

    @classmethod
    def before(cls):
        lists = os.path.join(cls.surf.data, "adblock/lists")
        os.makedirs(lists)
        with open(os.path.join(lists, "test.txt"), "w") as f:
            f.write("! Title: Test\n/ads/*\n##.ad-banner\n")

    def tracked(self, page):
        return page.js("window.tracked === true")

    def test_ads_go_and_the_site_can_be_excepted(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.assertFalse(self.tracked(page))
        until("the banner to hide", lambda: page.js("getComputedStyle(document.querySelector('.ad-banner')).display") == "none")
        surf.click(lambda n: "Block" in n or n.startswith("Site Settings") or "blocked" in n, "toggle button")
        surf.containing("Report a Broken Site")
        until("the switch", lambda: surf.all(role="switch") + surf.all(role="toggle button"))
        surf.keys("Esc")
        surf.set(block_ads=False)
        until("the script", lambda: self.tracked(surf.go(self.web.url("/"))), 30)

    def test_own_rules(self):
        surf = self.surf
        surf.set(block_ads=True, custom_filters="###p")
        until(
            "the rule to work",
            lambda: surf.go(self.web.url("/")).js("getComputedStyle(document.querySelector('#p')).display") == "none",
            30,
        )


class DangerousSitesTest(SurfTest):
    pages = PAGES

    @classmethod
    def before(cls):
        folder = cls.surf.path("dangerous")
        os.makedirs(folder)
        for name in ("malware.txt", "phishing.txt"):
            with open(os.path.join(folder, name), "w") as f:
                f.write(f"{name[:-4]}.example\n")
        cls.surf.extra["SURF_SAFE_BROWSING_DIR"] = folder

    def test_a_warning_comes_first(self):
        surf = self.surf
        surf.enter("http://malware.example/")
        surf.find("Dangerous Site Ahead")
        surf.click("Visit This Unsafe Site", "button")
        surf.page("http://malware.example/")
        surf.enter("http://phishing.example/")
        surf.find("Deceptive Site Ahead")
        surf.click(next(b.name for b in surf.all(lambda n: n in ("Go Back", "Close Page"), "button")))


class CertificatesTest(SurfTest):
    pages = {"https://unknown.example/": "<title>Secure</title>"}

    def icon(self):
        self.surf.address.act("activate-primary-icon")

    def test_an_unknown_certificate(self):
        surf = self.surf
        surf.enter("https://unknown.example/")
        surf.find("Connection Not Secure")
        surf.click("Advanced", "button")
        surf.click("Hide Advanced", "button")
        surf.click("Advanced", "button")
        surf.click("Continue to unknown.example (Unsafe)", "button")
        surf.page("https://unknown.example/")
        until("its title", lambda: surf.tabs() == ["Secure"])
        self.icon()
        surf.click("Certificate…", "button")
        surf.find("Fingerprints")
        surf.click("Copy PEM")
        surf.close(surf.find(role="dialog").name)
        self.icon()
        surf.click("Stop Allowing This Certificate", "button")
        surf.find("Connection Not Secure")


class SecureFirstTest(SurfTest):
    settings = {"https-first": True}
    pages = {
        "https://surf-both.net/": "<title>Secure</title>",
        "http://surf-both.net/": "<title>Plain</title>",
        "http://surf-plain.net/": "<title>Only Plain</title>",
        "https://surf-plain.net/": lambda request: request.wfile.close(),
    }
    flags = "ignore-certificate-errors"

    def test_https_comes_first(self):
        self.surf.enter("http://surf-both.net/")
        self.surf.page("https://surf-both.net/")
        self.surf.enter("http://surf-plain.net/")
        self.surf.find("Secure Connection Not Available")
        self.surf.click("Continue to HTTP Site", "button")
        self.surf.page("http://surf-plain.net/")


class ListUpdatesTest(SurfTest):
    """Filter lists, dangerous sites and paywall rules are fetched."""

    env = {"SURF_NO_LIST_UPDATES": None}

    def test_they_are_asked_for(self):
        until("the requests", lambda: any("malware-filter" in u for _, u in self.web.requests), 40)
        until("the lists", lambda: any("easylist" in u or "uBlock" in u or "ublock" in u for _, u in self.web.requests), 40)
