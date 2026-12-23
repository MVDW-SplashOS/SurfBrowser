"""The developer tools."""

import time

from surf import SurfTest, until

PAGES = {
    "/": "<title>Dev</title><style>p { color: red }</style><body><p id=p class=x>text</p><div><b>in</b></div>"
    "<script>console.log('hello', {a: 1}); console.warn('careful'); console.error('broken')</script>",
    "/data": ("application/json", '{"a": [1, 2]}'),
}


class DevToolsTest(SurfTest):
    pages = PAGES

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))

    def test_elements(self):
        surf = self.surf
        surf.keys("F12")
        surf.keys("Ctrl+Shift+c")
        surf.press(self.page, "#p")
        surf.containing("color: red")
        surf.point(surf.find("Computed", "page tab"))
        surf.point(surf.find("Styles", "page tab"))
        surf.click("Close DevTools (F12)")
        surf.gone("Close DevTools (F12)")

    def test_console(self):
        surf = self.surf
        surf.keys("Ctrl+Shift+j")
        for text in ("hello", "careful", "broken"):
            surf.containing(text)
        surf.fields("JavaScript")[0].write("6 * 7")
        surf.keys("Enter")
        surf.containing("42")
        surf.fields("JavaScript")[0].write("nothing.here")
        surf.keys("Enter")
        surf.containing("ReferenceError")
        surf.fields("Filter")[0].write("careful")
        until("only the warning", lambda: not surf.all(lambda n: "broken" in n))
        surf.fields("Filter")[0].write("")
        surf.click("Clear Console")
        until("nothing", lambda: not surf.all(lambda n: "careful" in n))
        surf.keys("F12")

    def test_an_object(self):
        surf = self.surf
        surf.keys("Ctrl+Shift+j")
        surf.fields("JavaScript")[0].write("({name: 'it', list: [1, 2], nothing: null, on: true, f() {}, big: Array(300).fill(7)})")
        surf.keys("Enter")
        surf.find(lambda n: n.startswith("{name: "), "button").act("activate")
        surf.containing("[[Prototype]]")
        surf.find(lambda n: n.startswith("big: "), "button").act("activate")
        # (below what fits)
        until("the rest of it", lambda: surf.all(lambda n: n.startswith("… ") and n.endswith(" more"), showing=False))
        surf.click("Clear Console")
        surf.keys("F12")

    def test_network(self):
        surf = self.surf
        surf.keys("F12")
        surf.point(surf.find("Network", "page tab"))
        self.page.js("fetch('/data').then(r => r.json()); 0")
        surf.point(surf.containing("/data", "list item"), dy=14)
        surf.containing("application/json")
        surf.fields("Filter")[0].write("nosuchthing")
        until("nothing", lambda: not surf.all(lambda n: "/data" in n, "list item"))
        surf.fields("Filter")[0].write("")
        surf.click("Clear", "button")
        surf.click("Reload Page", "button")
        surf.containing("localhost", "list item")
        surf.keys("F12")

    def test_inspect(self):
        surf = self.surf
        surf.press(self.page, "#p", 3)
        surf.menu("ctx.inspect")
        surf.containing("color: red")
        surf.keys("F12")


class ChromiumDevToolsTest(SurfTest):
    pages = PAGES

    def test_chromiums_own(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("F12")
        before = len(surf.targets("other")) + len(surf.targets("page"))
        surf.click("All DevTools: Sources, Performance, Memory, Application…")
        until("them", lambda: len(surf.targets("other")) + len(surf.targets("page")) > before)


class LivePageTest(SurfTest):
    """A page with everything a page can have, that changes while it is
    looked at."""

    pages = {
        "/": "<!doctype html><title>Live</title><link rel=stylesheet href=/s.css><style>"
        "@media (min-width: 10px) { #p { color: green !important; margin: 1px } } #p { colr: red; --own: 1 }</style>"
        "<body><!-- a note --><p id=p class=x style='padding: 2px' data-long='" + "y" * 300 + "'>text</p>"
        "<div id=host></div><iframe srcdoc='<b>framed</b>'></iframe><ul id=list><li>one</li><li>two <i>2</i></li></ul><br>"
        "<script>host.attachShadow({mode: 'open'}).innerHTML = '<em>in the shadow</em>'</script>",
        "/s.css": ("text/css", "p { font-weight: bold }"),
    }

    def setUp(self):
        # (left open by a test that failed)
        if self.surf.all("Close DevTools (F12)"):
            self.surf.keys("F12")
        self.page = self.surf.go(self.web.url("/"))

    def test_elements_follow_the_page(self):
        surf, page = self.surf, self.page
        surf.press(page, "#p", 3)
        surf.menu("ctx.inspect")
        surf.containing("color: green")
        surf.containing("font-weight: bold")
        surf.containing("user agent stylesheet")
        for code in (
            "p.setAttribute('data-new', 'fresh')", "p.setAttribute('data-new', 'again')", "p.removeAttribute('class')",
            "p.firstChild.data = 'other text'", "list.append(document.createElement('li'))", "list.firstChild.remove()",
            "p.after(document.createElement('aside'))", "document.querySelector('aside').append('words', document.createElement('b'))",
            "document.querySelector('iframe').remove()", "p.textContent = ''", "host.shadowRoot.append('more')",
        ):  # fmt: skip
            page.js(code + "; 0")
            time.sleep(0.15)
        surf.containing("data-new")
        surf.point(surf.find("Computed", "page tab"))
        filter = [f for f in surf.fields() if "ilter" in f.name] or surf.fields("Filter")
        filter[-1].write("color")
        time.sleep(0.5)
        surf.keys("F12")
        surf.gone("Close DevTools (F12)")

    def test_an_elements_menu(self):
        surf, page = self.surf, self.page
        surf.press(page, "#p", 3)
        surf.menu("ctx.inspect")
        surf.containing("<div id=")
        time.sleep(1)  # (the tree scrolls to the element)
        row = surf.containing("<div id=")
        # (their target, the element, is nothing the accessibility bus can
        # give: with the keyboard)
        page.js("scrollTo(0, 9999); 0")
        # (a scrolled list tells its rows' places a few pixels off: this one,
        # or the one above it)
        there = page.js("document.body.children.length")
        for steps in (0, 1, 2):
            surf.point(row, 3)
            time.sleep(0.5)
            for _ in range(steps):
                surf.keys("Down")
            surf.keys("Enter")
            time.sleep(0.5)
        until("it gone", lambda: page.js("document.body.children.length") == there - 1)
        surf.keys("F12")

    def test_what_the_console_shows(self):
        """Also what was logged before it opened: each time, not only the first."""
        surf, page = self.surf, self.page
        surf.keys("Ctrl+Shift+j")
        surf.find("Close DevTools (F12)")
        surf.keys("F12")
        surf.gone("Close DevTools (F12)")
        # (some of it before anyone looks)
        page.js("console.log({early: 1, deep: {x: 1}, f() {}, n: null, more: 1, evenmore: 2, last: 3}); console.log([1, 'two']); 0")
        surf.keys("Ctrl+Shift+j")
        page.js("console.info('for info'); console.debug('to debug'); console.table([1]); console.assert(false, 'asserted');"
                " console.group('grouped'); console.log('inside'); console.groupEnd(); console.log(new Map([[1, 2]]), /x/, Symbol('s'));"
                " console.log('same'); console.log('same'); console.log('same'); console.trace('from here'); 0")  # fmt: skip
        for text in ("early", "for info", "asserted", "grouped", "same", "from here"):
            surf.containing(text)
        page.js("setTimeout(() => { throw new Error('thrown') }); Promise.reject(new Error('refused')); 0")
        surf.containing("thrown")
        surf.containing("refused")
        entry = surf.fields("JavaScript")[0]
        for code, shown in (("({a: {b: 1}})", "a:"), ("await Promise.resolve('waited')", "waited"), ("let q = 5", "undefined"),
                            ("document.body", "body"), ("'text'", '"text"')):  # fmt: skip
            entry.write(code)
            surf.keys("Enter")
            surf.containing(shown)
        # what was typed before
        surf.keys("Up")
        surf.keys("Up")
        surf.keys("Down")
        self.assertFalse(surf.all(lambda n: "groupEnd" in n))
        page.js("console.clear(); 0")
        surf.containing("Console was cleared")
        surf.keys("F12")

    def test_docked_elsewhere(self):
        surf = self.surf
        surf.keys("F12")
        for button in surf.window.all(lambda n: "Dock" in n or "Window" in n):
            if any(a in button.actions() for a in ("click", "toggle")):
                button.click()
                time.sleep(0.5)
        surf.go(self.web.url("/s.css"))
        time.sleep(0.5)
        surf.go(self.web.url("/"))
        surf.keys("F12")


class RequestsTest(SurfTest):
    """Every kind of request the Network page lists, and what it shows of
    their answers."""

    pages = {
        "/": "<title>Requests</title><p>here",
        "/json": ("application/json", '{"answer":{"a":[1,2]}}'),
        "/moved": (302, {"location": "/json"}, ""),
        "/empty": ("text/plain", ""),
        "/long": ("text/plain", "x" * 3_000_000),
        "/a.svg": ("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='3'/>"),
        "/broken.png": ("image/png", b"no picture"),
        "/cached": (200, {"cache-control": "max-age=1000"}, ("text/plain", "kept")),
        "/slow": lambda request: time.sleep(5) or "late",
    }

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Network", "page tab"))

    def tearDown(self):
        self.surf.keys("F12")
        self.surf.gone("Close DevTools (F12)")

    def ask(self, code):
        self.page.js(f"{code}; 0")

    def row(self, path, *texts):
        """The request's row, once it says all of that."""

        def there():
            for r in self.surf.all(lambda n: n.endswith(path), "list item"):
                said = [w.name for w in r.tree()]
                if all(t in said for t in texts):
                    return r

        return until(f"{path}: {texts}", there)

    def response(self, path, *texts):
        surf = self.surf
        self.ask(f"fetch('{path}').then(r => r.arrayBuffer())")
        surf.point(self.row(path, "200"), dy=14)
        surf.point(surf.find("Response", "page tab"))
        for text in texts:
            surf.containing(text)

    def test_a_redirect(self):
        self.ask("fetch('/moved')")
        self.row("/moved", "302")
        self.row("/json", "200")

    def test_failures(self):
        self.ask("fetch('http://127.0.0.1:1/refused').catch(() => 0)")
        self.row("/refused", "failed")
        self.ask("c = new AbortController(); fetch('/slow', {signal: c.signal}).catch(() => 0); setTimeout(() => c.abort(), 500)")
        self.row("/slow", "failed")

    def test_from_the_cache(self):
        self.ask("fetch('/cached').then(r => r.text()).then(() => fetch('/cached'))")
        self.row("/cached", "cache")

    def test_a_web_socket(self):
        self.ask(f"new WebSocket('ws://localhost:{self.web.port}/socket')")
        self.row("/socket")

    def test_filtered_and_cleared(self):
        surf = self.surf
        self.ask("fetch('/json'); fetch('/empty'); fetch('data:text/plain,hello')")
        self.row("/json", "200")
        self.row("/empty", "200")
        surf.fields("Filter")[-1].write("empty")
        until("only it", lambda: not surf.all(lambda n: n.endswith("/json"), "list item"))
        surf.fields("Filter")[-1].write("")
        self.row("/json", "200")

    def test_responses(self):
        self.response("/empty", "This request has no response body")
        self.response("/broken.png", "This image cannot be shown")
        self.response("/a.svg")
        self.response("/json")
        self.response("/long")


class ManyRequestsTest(SurfTest):
    """A page that asks for more than the list keeps: Surf still answers (it
    froze after a few hundred), and the oldest are gone."""

    pages = {"/": "<title>Many</title>", "/oldest": ("text/plain", ""), "/empty": ("text/plain", "")}

    def test_the_oldest_go(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.keys("F12")
        surf.point(surf.find("Network", "page tab"))
        page.js("fetch('/oldest'); 0")
        surf.find(lambda n: n.endswith("/oldest"), "list item")
        page.js("window.n = 0; (async () => { for (; n < 2050; n++) await fetch('/empty?' + n) })(); 0")
        until("them", lambda: page.js("n") == 2050, 40)
        surf.containing("2000 requests")
        surf.fields("Filter")[-1].write("empty?2049")
        surf.find(lambda n: n.endswith("/empty?2049"), "list item")
        surf.containing("1 request ")
        surf.fields("Filter")[-1].write("oldest")
        surf.containing("0 requests")
        surf.click("Clear", "button")
        surf.containing("Requests show here")


class SelectedElementTest(SurfTest):
    """What is inspected stays inspected while the page changes it."""

    pages = {
        "/": "<!doctype html><title>Chosen</title><style>.big { font-size: 40px } @layer x { }</style>"
        "<body><p id=p>text</p><p id=q class=big>text</p><div id=far></div>",
        "/bare": "<!doctype html><title>Bare</title><body><xx-y id=x>text</xx-y>",
    }

    def inspect(self, path, element):
        page = self.surf.go(self.web.url(path))
        self.surf.press(page, element, 3)
        self.surf.menu("ctx.inspect")
        self.surf.find("Close DevTools (F12)")
        self.addCleanup(self.surf.keys, "F12")
        return page

    def test_its_styles_follow(self):
        surf = self.surf
        page = self.inspect("/", "#p")
        surf.containing("display: block")
        page.js("p.style.color = 'teal'; 0")
        surf.containing("color: teal")
        page.js("p.className = 'big'; 0")
        surf.containing("font-size: 40px")
        page.js("p.removeAttribute('class'); 0")
        surf.gone(lambda n: "font-size: 40px" in n)
        page.js("p.style.color = 'navy'; 0")
        surf.containing("color: navy")
        page.js("p.firstChild.data = 'other'; 0")
        time.sleep(0.5)
        page.js("p.style.color = 'olive'; 0")
        surf.containing("color: olive")

    def test_another_page(self):
        surf = self.surf
        self.inspect("/", "#q")
        surf.containing("font-size: 40px")
        surf.go(self.web.url("/bare"))
        surf.gone(lambda n: "font-size: 40px" in n)
