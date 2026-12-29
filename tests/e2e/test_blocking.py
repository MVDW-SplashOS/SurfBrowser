"""Content blocking, dangerous sites, and HTTPS."""

import base64
import json
import os
import time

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


class StubsTest(SurfTest):
    """Blocked requests answered with a stub (`$redirect`): the page can read
    it however it asks. YouTube asks doubleclick.net with cookies; a stub that
    fails there tells it of a content blocker."""

    pages = {
        "/": "<title>Videos</title>",
        "http://surf-ads.net/id": (200, {"Access-Control-Allow-Origin": "*"}, ("text/plain", "from the site")),
    }

    @classmethod
    def before(cls):
        folder = os.path.join(cls.surf.data, "adblock")
        os.makedirs(os.path.join(folder, "lists"))
        with open(os.path.join(folder, "lists/test.txt"), "w") as f:
            f.write("! Title: Test\n||surf-ads.net^$xmlhttprequest,redirect=noop.txt\n")
        stub = {"name": "noop.txt", "aliases": [], "kind": {"mime": "text/plain"}, "content": base64.b64encode(b"stub").decode()}
        with open(os.path.join(folder, "resources.json"), "w") as f:
            json.dump([stub], f)

    ASK = "fetch('http://surf-ads.net/id', {credentials: '%s'}).then(r => r.text(), e => 'failed: ' + e.message)"

    def test_with_and_without_cookies(self):
        page = self.surf.go(self.web.url("/"))
        for credentials in ("omit", "include"):
            with self.subTest(credentials=credentials):
                self.assertEqual(page.js(self.ASK % credentials), "stub")
        self.assertFalse([u for _, u in self.web.requests if "surf-ads.net" in u])

    def test_from_a_sandboxed_frame(self):
        """Its origin is the word null."""
        page = self.surf.go(self.web.url("/"))
        script = f"{self.ASK % 'include'}.then(t => parent.postMessage(t, '*'))"
        answer = page.js(
            "new Promise(r => { addEventListener('message', e => r(e.data), {once: true});"
            " const f = document.createElement('iframe'); f.sandbox = 'allow-scripts';"
            f" f.srcdoc = '<script>' + {json.dumps(script)} + '</' + 'script>'; document.body.append(f) }})"
        )
        self.assertEqual(answer, "stub")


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


NAMED = "https://github.com/MVDW-SplashOS/SurfBrowser/releases/download/adblock-resources/resources.json"


class FreshListsTest(SurfTest):
    """The lists that came are used at once, without a new start."""

    env = {"SURF_NO_LIST_UPDATES": None}
    pages = {
        "https://easylist.to/easylist/easylist.txt": "[Adblock Plus 2.0]\n||surf-fresh.net^\n" + "".join(f"||ads{i}.example^\n" for i in range(20)),
        NAMED: json.dumps([{"name": f"none{i}.js", "aliases": [], "kind": {"mime": "application/javascript"}, "content": ""} for i in range(20)]),
        "https://malware-filter.gitlab.io/malware-filter/urlhaus-filter-domains.txt": "nothing here",
        "https://curbengh.github.io/malware-filter/urlhaus-filter-domains.txt": "surf-danger.net\n" + "".join(f"bad{i}.example\n" for i in range(120)),
        "/": "<title>Page</title>",
        "http://surf-fresh.net/a.js": "window.came = 1",
    }  # fmt: skip

    def test_they_block(self):
        surf = self.surf
        until("the lists", lambda: "adblock: updated [\"easylist.txt\"]" in surf.output(), 40)
        until("the scriptlets", lambda: "updated the scriptlets" in surf.output())
        until("the dangerous sites", lambda: "121 dangerous sites listed" in surf.output())
        page = surf.go(self.web.url("/"))
        load = "new Promise(r => { const s = document.createElement('script'); s.src = 'http://surf-fresh.net/a.js?' + Math.random(); s.onload = () => r('came'); s.onerror = () => r('blocked'); document.head.append(s) })"
        until("it to be blocked", lambda: page.js(load) == "blocked")
        surf.enter("http://surf-danger.net/")
        surf.find("Dangerous Site Ahead")


def banner(html, title="Shop"):
    """A page that counts the clicks on its buttons."""
    return (
        f"<title>{title}</title><p>text</p>{html}<script>window.clicks = []; addEventListener('click', "
        "e => clicks.push(e.composedPath()[0].id || e.composedPath()[0].textContent), true)</script>"
    )


# a frame with a banner, that tells its page how often one is looked for, whether
# its button was clicked and whether it got a stylesheet
WATCHED_FRAME = """<div id=onetrust-consent-sdk><div id=onetrust-banner-sdk>
<button id=onetrust-reject-all-handler onclick="clicked = true">No</button></div></div><script>
let searched = 0, clicked = false;
const all = document.querySelectorAll;
document.querySelectorAll = function (s) { if (s.includes('onetrust')) searched++; return all.call(this, s); };
setInterval(() => parent.postMessage({ from: location.host, searched, clicked,
  styled: !!document.getElementById('surf-cookie-banners') }, '*'), 100);
</script>"""


class CookieBannersTest(SurfTest):
    """Real sites' rules, on stand-ins for the sites."""

    flags = "ignore-certificate-errors"

    pages = {
        # a site without a rule: a consent tool that comes late; no inline
        # scripts allowed but its own
        "https://unknown.example/": (
            "text/html",
            banner("")
            + "<script>setTimeout(() => { document.body.insertAdjacentHTML('beforeend', '<div id=onetrust-consent-sdk>"
            "<div id=onetrust-banner-sdk><button id=onetrust-reject-all-handler>No</button></div></div>') }, 800)</script>",
        ),
        # a rule: one button
        "https://www.pentaxforum.nl/": banner("<div class=note><input id=ok type=button value='cookies accepteren'></div>"),
        # two after another, the last to be waited for
        "https://www.taxfix.de/": banner(
            "<div class=ccb><button id=banner.customize onclick=\"setTimeout(() => document.body.insertAdjacentHTML("
            "'beforeend', '<button id=overlay.saveSelection>Save</button>'), 500)\">More</button></div>"
        ),
        # an XPath
        "https://www.iobroker.net/": banner("<div><div><p>This website uses cookies</p></div><button id=x>OK</button></div>"),
        # in a shadow root
        "https://winfuture.de/": banner(
            "<div id=cmpwrapper></div><script>document.querySelector('#cmpwrapper').attachShadow({mode: 'open'})"
            ".innerHTML = '<button id=yes class=cmpboxbtnyes>Yes</button>'</script>"
        ),
        # an event of its own instead of a click
        "https://www.marokko.nl/": banner(
            "<div class=cookiealert><button id=m class=button onmousedown='clicks.push(event.type)'>x</button></div>"
        ),
        "https://eqmac.app/": banner("<script>name += '.'</script>"),
        "https://www.telecinco.es/": banner("<script>name += '.'</script>"),
        # a player with its own banner, in a frame
        "https://news.example/": banner("<iframe src=https://www.dailymotion.com/embed/1></iframe>")
        + "<script>addEventListener('message', e => clicks.push(e.data))</script>",
        "https://www.dailymotion.com/embed/1": "<button class=np_DialogConsent-accept "
        "onclick=\"parent.postMessage('player', '*')\">OK</button>",
        # Cloudflare's captcha, beside a frame of any other site
        "https://captcha.example/": "<title>Captcha</title><script>window.told = {};"
        "addEventListener('message', e => told[e.data.from] = e.data)</script>"
        "<iframe src=https://challenges.cloudflare.com/turnstile></iframe><iframe src=https://other.example/></iframe>",
        "https://challenges.cloudflare.com/turnstile": WATCHED_FRAME,
        "https://other.example/": WATCHED_FRAME,
        # left before its banner is there
        "https://www.bol.example/": "<title>Next</title>",
        # changed objects of the page do no harm
        "https://broken.example/": "<title>Broken</title><script>delete window.Reflect; document.querySelectorAll = null</script>",
    }  # fmt: skip

    def clicks(self, address, *wanted):
        page = self.surf.go(address)
        until(f"{wanted} at {address}", lambda: page.js("clicks") == list(wanted), 12)
        return page

    def test_a_site_without_a_rule(self):
        page = self.surf.go("https://unknown.example/")
        # (clicked twice, to be sure)
        until("the clicks", lambda: page.js("clicks.length") == 2, 12)
        self.assertEqual(page.js("clicks[0]"), "onetrust-reject-all-handler")
        self.assertIn("display", page.js("document.querySelector('#surf-cookie-banners').textContent"))

    def test_rules(self):
        self.clicks("https://www.pentaxforum.nl/", "ok")
        self.clicks("https://www.taxfix.de/", "banner.customize", "overlay.saveSelection")
        self.clicks("https://www.iobroker.net/", "x")
        self.clicks("https://winfuture.de/", "yes")
        page = self.surf.go("https://www.marokko.nl/")
        until("the event", lambda: "mousedown" in page.js("clicks"), 12)

    def test_what_is_stored(self):
        # (stored, and loaded again once)
        for address, wanted in (
            ("https://eqmac.app/", "localStorage.EQM_PRIVACY_CONSENT_CHOSEN == 'true'"),
            ("https://www.telecinco.es/", "document.cookie.includes('ms_cookies_alert_accepted=true')"),
        ):
            page = self.surf.go(address)
            page.js("0")
            until("it", lambda: self.surf.page(address).js(wanted), 12)
            time.sleep(1.5)
            self.assertLessEqual(self.web.requests.count(("GET", address)), 3)

    def test_a_page_gone_back_to(self):
        surf, address = self.surf, "https://www.pentaxforum.nl/late"
        self.web.pages[address] = banner(
            "<script>addEventListener('pageshow', e => { if (e.persisted) { window.kept = true; setTimeout(() => "
            "document.body.insertAdjacentHTML('beforeend', '<div class=note><input id=ok type=button "
            "value=\"cookies accepteren\"></div>'), 1500) } })</script>"
        )
        surf.go(address)
        surf.go("https://www.bol.example/")
        time.sleep(0.5)
        surf.keys("Alt+Left")
        until("the page again", lambda: surf.page(address).js("window.kept"))
        until("its banner clicked", lambda: surf.page(address).js("clicks") == ["ok"], 12)

    def test_a_player_in_a_frame(self):
        self.clicks("https://news.example/", "player")

    def test_a_captcha_is_left_alone(self):
        """Cloudflare takes a search of its frame for a robot's."""
        page = self.surf.go("https://captcha.example/")
        told = lambda host: page.js(f"told['{host}']")  # noqa: E731
        until("the captcha", lambda: told("challenges.cloudflare.com"))
        # (the other frame says when it would have happened)
        until("the other frame's banner clicked", lambda: told("other.example")["clicked"], 12)
        time.sleep(1)
        other, captcha = told("other.example"), told("challenges.cloudflare.com")
        self.assertTrue(other["styled"] and other["searched"], other)
        self.assertEqual((captcha["searched"], captcha["clicked"], captcha["styled"]), (0, False, False))

    def test_a_page_with_changed_objects(self):
        page = self.surf.go("https://broken.example/")
        time.sleep(1)
        self.assertEqual(page.js("document.title"), "Broken")
