"""The site rules of Bypass Paywalls Clean, with made-up rules for made-up
sites: every page here comes from the test itself."""

import json
import os
import time

from surf import SurfTest, own_cef, until

UPDATES = "https://gitflic.ru/project/magnolia1234/bpc_updates/blob/raw"
RULES = {
    "Headers": {"domain": "headers.example", "useragent_custom": "Made up", "referer_custom": "https://from.example/"},
    "Cookies": {"domain": "cookies.example", "remove_cookies_select_drop": ["meter"]},
    "Inline": {"domain": "inline.example", "block_js_inline": "\\/news"},
    "Script": {"domain": "script.example", "block_regex": "\\/wall\\.js", "allow_cookies": 1},
    "Covered": {"domain": "covered.example", "allow_cookies": 1, "cs_code": [{"cond": "#wall", "rm_elem": 1}]},
    "Elsewhere": {"domain": "elsewhere.example", "allow_cookies": 1, "ld_archive_is": "#wall|#text"},
    "Frames": {"domain": "frames.example", "allow_cookies": 1, "cs_all_frames": 1, "cs_code": [{"cond": "#wall", "rm_elem": 1}]},
}
COVERED = "<title>Covered</title><p id=text>text</p><div id=wall>wall</div>"


def echo(request):
    return f"<title>Echo</title><pre>{json.dumps({k.lower(): v for k, v in request.headers.items()})}</pre>"


class SiteRulesTest(SurfTest):
    """The rules are fetched, used at once, and kept."""

    env = {"SURF_NO_LIST_UPDATES": None}
    flags = "ignore-certificate-errors"
    pages = {
        UPDATES: ("application/json", json.dumps(RULES)),
        "https://headers.example/": echo,
        "https://cookies.example/": "<title>Cookies</title><script>if (!location.search) { document.cookie = 'meter=3'; document.cookie = 'login=me' }</script>",
        "https://inline.example/news": "<title>Inline</title><script>window.inline = 1</script><script src=/a.js></script>",
        "https://inline.example/a.js": ("text/javascript", "window.file = 1"),
        "https://script.example/": "<title>Script</title><script src=/wall.js></script><script src=/a.js></script>",
        "https://script.example/wall.js": ("text/javascript", "window.wall = 1"),
        "https://script.example/a.js": ("text/javascript", "window.file = 1"),
        "https://covered.example/": COVERED,
        "https://elsewhere.example/": COVERED,
        "https://missing.example/": COVERED,
        "https://frames.example/": "<title>Frames</title><iframe src=/frame></iframe>",
        "https://frames.example/frame": COVERED,
        "https://joins.example/": "<title>Joins</title><script src=/leaky-paywall.js></script>",
        "https://plain.example/": COVERED,
        "https://amp.example/a": "<title>The page itself</title>",
        # (what it finds, and the copy)
        **{f"https://archive.{end}/https://elsewhere.example/": '<div class="TEXT-BLOCK"><a href="https://copy.example/1">1</a></div>' for end in ("fo", "is", "li", "md", "ph", "vn")},
        "https://copy.example/1": "<p id=text>the text of elsewhere</p>",
    }  # fmt: skip

    def setUp(self):
        until("the rules", lambda: os.path.exists(os.path.join(self.surf.data, "paywall/sites_updated.json")), 40)
        time.sleep(0.5)
        # (with a stock CEF a tab from before the rules came keeps to the old
        # ones, see ChangedForOpenTabsTest)
        self.surf.keys("Ctrl+t")

    def test_headers(self):
        page = self.surf.go("https://headers.example/")
        until("the page", lambda: page.js("!!document.querySelector('pre')"))
        sent = json.loads(page.js("document.querySelector('pre').textContent"))
        self.assertEqual((sent["user-agent"], sent["referer"]), ("Made up", "https://from.example/"))

    def test_cookies(self):
        page = self.surf.go("https://cookies.example/")
        until("one to go", lambda: page.js("document.cookie") == "login=me")

    def test_scripts(self):
        page = self.surf.go("https://inline.example/news")
        until("the file", lambda: page.js("window.file === 1"))
        self.assertFalse(page.js("window.inline === 1"))
        page = self.surf.go("https://script.example/")
        until("the file", lambda: page.js("window.file === 1"))
        self.assertFalse(page.js("window.wall === 1"))

    def test_what_covers_the_page(self):
        gone = "!document.querySelector('#wall')"
        page = self.surf.go("https://covered.example/")
        until("it to go", lambda: page.js(gone))
        page = self.surf.go("https://frames.example/")
        until("it to go in the frame", lambda: page.js("!frames[0].document.querySelector('#wall') && !!frames[0].document.querySelector('#text')"))
        page = self.surf.go("https://plain.example/")
        time.sleep(2)
        self.assertFalse(page.js(gone), "a site without a rule")

    def test_a_text_from_elsewhere(self):
        page = self.surf.go("https://elsewhere.example/")
        until("the text", lambda: "the text of elsewhere" in page.js("document.body.textContent"))

    def test_a_site_that_joins_a_group(self):
        self.surf.go("https://joins.example/")
        until("it to join", lambda: "paywall: joins.example is a site of ###_wp_leaky_paywall" in self.surf.output())
        until("it to load again", lambda: self.web.requests.count(("GET", "https://joins.example/")) == 2)

    def test_the_page_instead_of_its_copy(self):
        self.surf.enter("https://amp-example.cdn.ampproject.org/c/s/amp.example/a")
        until("the page", lambda: "The page itself" in self.surf.tabs())

    def test_z_switched_off(self):
        surf = self.surf
        surf.set(bypass_paywalls=False)
        time.sleep(1)
        surf.keys("Ctrl+t")
        page = surf.go("https://covered.example/?off")
        time.sleep(2)
        self.assertTrue(page.js("!!document.querySelector('#wall')"))
        surf.set(bypass_paywalls=True)
        time.sleep(1)
        surf.keys("Ctrl+t")
        page = surf.go("https://covered.example/?on")
        until("it to go", lambda: page.js("!document.querySelector('#wall')"))


class SiteRulesKeptTest(SurfTest):
    """Rules of today are not fetched again."""

    env = {"SURF_NO_LIST_UPDATES": None}
    flags = "ignore-certificate-errors"
    pages = {"https://covered.example/": COVERED}

    @classmethod
    def before(cls):
        folder = os.path.join(cls.surf.data, "paywall")
        os.makedirs(folder)
        with open(os.path.join(folder, "sites_updated.json"), "w") as f:
            json.dump(RULES, f)

    def test_they_are_used(self):
        page = self.surf.go("https://covered.example/")
        until("it to go", lambda: page.js("!document.querySelector('#wall')"))
        self.assertFalse([u for _, u in self.web.requests if "gitflic" in u])


class NoSiteRulesTest(SurfTest):
    """What came is no rules file: the ones in use stay."""

    env = {"SURF_NO_LIST_UPDATES": None}
    pages = {UPDATES: "<title>Sorry</title>"}

    def test_it_is_not_kept(self):
        until("the warning", lambda: "cannot update the rules: not a rules file" in self.surf.output(), 40)
        self.assertFalse(os.path.exists(os.path.join(self.surf.data, "paywall/sites_updated.json")))


@own_cef
class ChangedForOpenTabsTest(SurfTest):
    """What is changed holds in open tabs too, also when the next page is in
    another process than the one there was."""

    env = SiteRulesKeptTest.env
    flags = "ignore-certificate-errors"
    pages = {
        "https://covered.example/": COVERED,
        "https://covered.example/2": COVERED,
        "https://other.example/": "<title>Other</title>",
        "https://ads.example/": "<title>Ads</title><p class=surf-made-up>ad</p>",
        "https://www.pentaxforum.nl/": "<title>Banner</title><div class=note><input id=ok type=button value='cookies accepteren' onclick='window.clicked = 1'></div>",
    }  # fmt: skip
    before = SiteRulesKeptTest.__dict__["before"]

    def setUp(self):
        self.surf.keys("Ctrl+t")
        self.surf.go("https://other.example/")

    def change(self, **settings):
        self.surf.set(**settings)
        time.sleep(1.5)

    def test_site_rules(self):
        surf, wall = self.surf, "!!document.querySelector('#wall')"
        self.change(bypass_paywalls=False)
        page = surf.go("https://covered.example/")
        time.sleep(2.5)
        self.assertTrue(page.js(wall), "it is off")
        surf.go("https://other.example/")
        self.change(bypass_paywalls=True)
        page = surf.go("https://covered.example/")
        until("it to work again", lambda: not page.js(wall))
        # (a process that has the page of before, kept to go back to)
        surf.go("https://other.example/")
        self.change(bypass_paywalls=False)
        surf.keys("Alt+Left")
        until("the page of before", lambda: "Covered" in surf.tabs())
        page = surf.go("https://covered.example/2")
        time.sleep(2.5)
        self.assertTrue(page.js(wall), "it is off again")
        self.change(bypass_paywalls=True)

    def test_cookie_banners(self):
        self.change(block_cookie_banners=False)
        page = self.surf.go("https://www.pentaxforum.nl/")
        time.sleep(2.5)
        self.assertFalse(page.js("window.clicked === 1"))
        self.change(block_cookie_banners=True)

    def test_own_rules(self):
        self.change(custom_filters="##.surf-made-up")
        until("the rules", lambda: "adblock: new filters" in self.surf.output())
        page = self.surf.go("https://ads.example/")
        until("it to be hidden", lambda: page.js("getComputedStyle(document.querySelector('.surf-made-up')).display") == "none")
