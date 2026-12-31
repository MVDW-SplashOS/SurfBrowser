"""The developer tools."""

import time

from surf import SurfTest, until



def press(surf, name, role=None):
    """Presses what is made anew now and then (a rule, when it changes)."""
    time.sleep(0.5)
    until(f"{name} to work", lambda: surf.find(name, role).click() or True)


def enter(surf, field, text):
    """Types into a field of the panel, and Enter."""
    field = surf.fields(field)[0]
    surf.point(field)
    field.write(text)
    surf.keys("Enter")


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
        surf.click("All DevTools: Extensions' Panels, Timeline, Lighthouse…")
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
        # (Delete Element is the last: Up goes there from the top. A scrolled
        # list tells its rows' places a few pixels off: this one, or the one
        # above it)
        there = page.js("document.body.children.length")
        for steps in (1, 2, 3, 4):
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


class EditedStylesTest(SurfTest):
    """The Styles page changes the page's rules."""

    pages = {
        "/": "<!doctype html><title>Edited</title><link rel=stylesheet href=/s.css>"
        "<body><p id=p>text</p><p id=q><b id=b>two</b></p><button id=k>Key</button>",
        "/s.css": ("text/css", "p {\n  color: red;\n  margin: 3px\n}\n#p { colr: blue }\n"
                   "#p::before { content: 'x' }\n#k:hover { color: rgb(1, 2, 3) }\n"),
    }  # fmt: skip

    def inspect(self, element):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.press(self.page, element, 3)
        self.surf.menu("ctx.inspect")
        self.surf.find("Close DevTools (F12)")
        self.addCleanup(self.surf.keys, "F12")

    def style(self, element, name):
        return self.page.js(f"getComputedStyle({element})['{name}']")

    def tick(self, name):
        """Presses a box in a rule (a small one, inside of much padding)."""
        time.sleep(0.5)
        self.surf.point(self.surf.find(name, "check box"), dx=9, dy=10)

    def test_declarations(self):
        surf = self.surf
        self.inspect("#p")
        surf.containing("Pseudo ::before")
        press(surf, "color: red;", "button")
        surf.fields("Declaration")[0].write("color: rgb(0, 0, 9)")
        surf.keys("Enter")
        until("the new color", lambda: self.style("p", "color") == "rgb(0, 0, 9)")
        self.tick("Use margin: 3px")
        until("no margin", lambda: self.style("p", "marginLeft") == "0px")
        self.tick("Use margin: 3px")
        until("the margin", lambda: self.style("p", "marginLeft") == "3px")
        press(surf, "Add Declaration to p", "button")
        surf.fields("Declaration")[0].write("top: 7px")
        surf.keys("Enter")
        surf.find("top: 7px;", "button")
        self.assertEqual(self.page.js("document.styleSheets[0].cssRules[0].style.top"), "7px")
        # Escape: as it was
        press(surf, "top: 7px;", "button")
        surf.fields("Declaration")[0].write("top: 8px")
        surf.keys("Esc")
        surf.find("top: 7px;", "button")
        press(surf, "Add Declaration to element.style", "button")
        surf.fields("Declaration")[0].write("opacity: 0.5")
        surf.keys("Enter")
        until("its own style", lambda: self.page.js("p.getAttribute('style')") == "opacity: 0.5;")

    def test_what_comes_from_above(self):
        self.inspect("#b")
        self.surf.containing("Inherited from p")
        self.surf.containing("color: red")
        self.assertFalse(self.surf.all(lambda n: n.startswith("margin: 3px")))

    def test_a_held_state(self):
        surf = self.surf
        self.inspect("#k")
        self.page.js("document.body.dataset.x = 1; 0")
        surf.find("Force Element State", "toggle button").click()
        time.sleep(0.5)
        surf.keys("space")  # (:hover is the first)
        until("the hovered color", lambda: self.style("k", "color") == "rgb(1, 2, 3)")
        surf.keys("Esc")

    def test_find_and_edit(self):
        surf = self.surf
        self.inspect("#p")
        enter(surf, "Find Text, Selector or XPath", "#q > b")
        surf.containing("Inherited from p")
        surf.containing("1 of 1")
        # Edit as HTML is the first of its menu
        row = surf.containing("<b id=")
        for steps in (0, 1):
            surf.point(row, 3)
            time.sleep(0.5)
            for _ in range(steps):
                surf.keys("Down")
            surf.keys("Enter")
            time.sleep(1)
            if surf.all("Edit as HTML"):
                break
        surf.fields("HTML")[0].write("<i id=b>three</i><u>four</u>")
        surf.click("Apply", "button")
        # (or the row above it: see test_an_elements_menu)
        until("it", lambda: '<i id="b">three</i><u>four</u>' in self.page.js("document.body.innerHTML"))


class DebuggerTest(SurfTest):
    """Sources: breakpoints, steps, and what is known where the page stops."""

    pages = {
        "/": "<!doctype html><title>Debug</title><script src=/a.js></script>\n<body>\n<script>\nfunction inside() {\n"
        "  return 'in the page';\n}\n</script>",
        "/a.js": ("text/javascript", "function add(a, b) {\n  const sum = a + b;\n  return sum;\n}\n"
                  "function twice(n) {\n  return add(n, n);\n}\n"
                  "function fail() {\n  throw new Error('caught nowhere');\n}\n"),
        "/b.js": ("text/javascript", "\n\nconsole.log('from b')"),
        "/other": "<!doctype html><title>Other</title><p>here",
    }  # fmt: skip

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Sources", "page tab"))
        self.source = self.surf.find("Source")

    def tearDown(self):
        if self.surf.all("Close DevTools (F12)"):
            self.surf.click("Close DevTools (F12)")
            self.surf.gone("Close DevTools (F12)")

    def breakpoint(self, line):
        """With the keyboard, on that line (from 1)."""
        until("the script", lambda: "function add" in self.source.text)
        self.surf.point(self.source)
        self.surf.keys("Ctrl+Home")
        for _ in range(line - 1):
            self.surf.keys("Down")
        self.surf.keys("Ctrl+b")
        self.surf.find(f"a.js:{line}", "button")

    def test_a_breakpoint(self):
        surf, page = self.surf, self.page
        self.breakpoint(2)
        page.js("setTimeout(() => { window.got = twice(4) }); 0")
        surf.containing("Paused on breakpoint")
        surf.containing("add  a.js:2")
        surf.containing("twice  a.js:6")
        surf.containing("a: 4")
        surf.click("Step Over")
        surf.containing("add  a.js:3")
        # what is typed runs there
        surf.point(surf.find("Console", "page tab"))
        enter(surf, "JavaScript", "sum * 100")
        surf.containing("800")
        surf.point(surf.find("Sources", "page tab"))
        surf.click("Resume")
        surf.gone(lambda n: n.startswith("Paused"))
        until("it to go on", lambda: page.js("window.got") == 8)
        surf.click("Remove Breakpoint")
        surf.gone("a.js:2", "button")
        time.sleep(0.5)
        self.assertEqual(page.js("twice(5)"), 10)

    def test_closed_while_paused(self):
        self.breakpoint(2)
        self.page.js("setTimeout(() => { window.got = twice(4) }); 0")
        self.surf.containing("Paused on breakpoint")
        self.surf.click("Close DevTools (F12)")
        until("it to go on", lambda: self.page.js("window.got") == 8)

    def test_another_page_while_paused(self):
        self.breakpoint(2)
        self.page.js("setTimeout(() => twice(4)); 0")
        self.surf.containing("Paused on breakpoint")
        self.surf.go(self.web.url("/other"))
        self.surf.gone(lambda n: n.startswith("Paused"))

    def test_a_reload_while_paused(self):
        self.breakpoint(2)
        self.page.js("window.old = 1; setTimeout(() => twice(4)); 0")
        self.surf.containing("Paused on breakpoint")
        self.surf.keys("Ctrl+r")
        self.surf.gone(lambda n: n.startswith("Paused"))
        until("the new page", lambda: self.page.js("window.old") is None)
        # (the breakpoint stays)
        self.surf.find("a.js:2", "button")

    def test_its_tab_closes_while_paused(self):
        surf = self.surf
        self.breakpoint(2)
        self.page.js("setTimeout(() => twice(4)); 0")
        surf.containing("Paused on breakpoint")
        surf.keys("Ctrl+t")
        until("another tab", lambda: len(surf.tabs()) > 1 and "New Tab" in surf.tabs())
        surf.point(surf.find("Debug", "page tab"))
        surf.containing("Paused on breakpoint")
        surf.keys("Ctrl+w")
        until("it gone", lambda: "Debug" not in surf.tabs())
        surf.go(self.web.url("/other"))

    def test_exceptions(self):
        surf = self.surf
        surf.click("Pause on Uncaught Exceptions")
        time.sleep(0.5)
        self.page.js("setTimeout(fail); 0")
        surf.containing("Paused on exception: Error: caught nowhere")
        surf.click("Resume")
        surf.gone(lambda n: n.startswith("Paused"))

    def test_from_the_console(self):
        surf = self.surf
        until("the script", lambda: "function add" in self.source.text)
        surf.point(surf.find("Console", "page tab"))
        # (a line of the page, below its markup)
        self.page.js("const s = document.createElement('script'); s.src = '/b.js'; document.head.append(s); 0")
        surf.containing("from b")
        press(surf, "b.js:3", "button")
        until("that script", lambda: "from b" in surf.find("Source").text)


class StorageTest(SurfTest):
    """What a site keeps, looked at and changed."""

    pages = {
        "/": (200, {"set-cookie": "biscuit=crumbs; Path=/"}, "<!doctype html><title>Keeps</title><p>here"),
        "/sw.js": ("text/javascript", "addEventListener('fetch', () => {})"),
        "/kept": ("text/plain", "kept text"),
    }
    KEEP = """(async () => {
        localStorage.setItem('fruit', 'apple'); localStorage.setItem('other', '{"a":1}'); sessionStorage.setItem('now', 'here');
        await new Promise(done => {
            const r = indexedDB.open('things', 1);
            r.onupgradeneeded = () => { r.result.createObjectStore('boxes'); r.result.createObjectStore('bags') };
            r.onsuccess = () => {
                const t = r.result.transaction('boxes', 'readwrite');
                t.objectStore('boxes').put({colour: 'green'}, 'first');
                t.oncomplete = () => { r.result.close(); done() };
            };
        });
        await (await caches.open('shelf')).add('/kept');
        return 1;
    })()"""

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.page.js(self.KEEP)
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Application", "page tab"))
        self.addCleanup(self.surf.keys, "F12")

    def kind(self, steps):
        """The kind that many below the first."""
        if steps:
            self.surf.find("Local Storage", "toggle button").click()
            time.sleep(0.5)
            for _ in range(steps):
                self.surf.keys("Down")
            self.surf.keys("Enter")

    def test_local_storage(self):
        surf, page = self.surf, self.page
        surf.point(surf.find("fruit", "list item"), dy=5)
        surf.click("Edit…")
        surf.fields("Value")[0].write("pear")
        surf.click("Save")
        until("the new value", lambda: page.js("localStorage.fruit") == "pear")
        surf.containing("pear")
        # as the page changes it
        page.js("localStorage.setItem('late', 'x'); 0")
        surf.point(surf.find("late", "list item"), dy=5)
        surf.click("Delete", "button")
        until("it gone", lambda: page.js("localStorage.getItem('late')") is None)
        surf.click("Add Entry")
        surf.fields("Name")[0].write("added")
        surf.click("Save")
        until("it there", lambda: page.js("localStorage.getItem('added')") == "")
        surf.click("Delete All of These")
        until("none left", lambda: page.js("localStorage.length") == 0)
        surf.containing("Nothing here")

    def test_session_storage(self):
        self.kind(1)
        self.surf.find("now", "list item")

    def test_cookies(self):
        surf, page = self.surf, self.page
        self.kind(2)
        surf.point(surf.find("biscuit", "list item"), dy=5)
        surf.click("Edit…")
        surf.fields("Value")[0].write("whole")
        surf.click("Save")
        until("the new value", lambda: "biscuit=whole" in page.js("document.cookie"))
        self.assertEqual(page.js("document.cookie").count("biscuit"), 1)
        surf.point(surf.find("biscuit", "list item"), dy=5)
        surf.click("Delete", "button")
        until("it gone", lambda: "biscuit" not in page.js("document.cookie"))

    def test_databases(self):
        surf, page = self.surf, self.page
        self.kind(3)
        surf.containing("things")
        surf.find(lambda n: n.startswith("things"), "toggle button").click()
        time.sleep(0.5)
        surf.keys("Down")
        surf.keys("Enter")
        surf.point(surf.find("first", "list item"), dy=5)
        surf.containing("colour")
        surf.click("Delete", "button")
        count = """new Promise(done => { const r = indexedDB.open('things'); r.onsuccess = () => {
            const n = r.result.transaction('boxes').objectStore('boxes').count();
            n.onsuccess = () => { r.result.close(); done(n.result) } } })"""
        until("it gone", lambda: page.js(count) == 0)

    def test_caches(self):
        surf, page = self.surf, self.page
        self.kind(4)
        surf.point(surf.find(lambda n: n.endswith("/kept"), "list item"), dy=5)
        until("its text", lambda: any("kept text" in w.text for w in surf.all(role="text") if w.text))
        surf.click("Delete", "button")
        until("it gone", lambda: page.js("caches.open('shelf').then(c => c.keys()).then(k => k.length)") == 0)

    def test_service_workers(self):
        surf, page = self.surf, self.page
        page.js("navigator.serviceWorker.register('/sw.js').then(() => navigator.serviceWorker.ready).then(() => 1)")
        self.kind(5)
        surf.point(surf.find(self.web.url("/"), "list item"), dy=5)
        surf.click("Delete", "button")
        until("it gone", lambda: page.js("navigator.serviceWorker.getRegistrations().then(r => r.length)") == 0)

    def test_everything_goes(self):
        surf, page = self.surf, self.page
        surf.click("Clear Site Data…")
        surf.containing("Clear Site Data?")
        surf.click("Clear")
        until("nothing", lambda: page.js("localStorage.length") == 0 and "biscuit" not in page.js("document.cookie"))


class MeasuredTest(SurfTest):
    """Performance and Memory."""

    pages = {
        "/": "<!doctype html><title>Busy</title><script>class Leaked { constructor() { this.n = 1 } }\nvar kept = [];\n"
        "function burn(ms) { const end = performance.now() + ms; while (performance.now() < end); }</script><p>text"
    }

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.addCleanup(self.surf.keys, "F12")

    def test_a_recording(self):
        surf = self.surf
        surf.point(surf.find("Performance", "page tab"))
        surf.containing(" %")
        surf.containing(" ms")
        surf.click("Record")
        surf.containing("Recording…")
        time.sleep(0.5)
        self.page.js("burn(400); 0")
        surf.click("Stop")
        surf.containing("Busy for")
        surf.find("burn")
        surf.find("localhost:3", "button").click()
        until("the page's text", lambda: "function burn" in surf.find("Source").text)

    def test_snapshots(self):
        surf = self.surf
        surf.point(surf.find("Memory", "page tab"))
        surf.containing("B of ")
        surf.click("Collect Garbage")
        surf.click("Take Snapshot")
        surf.containing(" objects, ")
        self.page.js("for (let i = 0; i < 25; i++) kept.push(new Leaked()); 0")
        surf.click("Take Snapshot")
        surf.containing("(before: ")
        surf.fields("Filter")[-1].write("Leaked")
        surf.find("+25")


class NetworkOptionsTest(SurfTest):
    """What the Network page changes of the network, and what was sent."""

    pages = {"/": "<title>Net</title><p>here", "/next": "<title>Next</title><p>there", "/data": ("text/plain", "ok")}

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Network", "page tab"))
        self.addCleanup(self.surf.keys, "F12")

    def test_offline_and_on_again(self):
        surf, page = self.surf, self.page
        fetches = "fetch('/data').then(() => 'there', () => 'not')"
        self.assertEqual(page.js(fetches), "there")
        surf.find("Network Options", "toggle button").click()
        time.sleep(0.5)
        surf.find("No Throttling", "toggle button").click()
        time.sleep(0.5)
        for _ in range(4):
            surf.keys("Down")
        surf.keys("Enter")
        until("no network", lambda: page.js(fetches) == "not")
        surf.keys("Esc")
        # closing DevTools ends it
        surf.click("Close DevTools (F12)")
        until("the network", lambda: page.js(fetches) == "there")
        surf.keys("F12")

    def test_the_log_stays(self):
        surf, page = self.surf, self.page
        page.js("fetch('/data?first=1', {method: 'POST', body: '{\"sent\": 1}'}); 0")
        surf.point(surf.containing("/data?first", "list item"), dy=14)
        surf.point(surf.find("Payload", "page tab"))
        surf.containing("Query Parameters")
        surf.containing("Request Body")
        surf.click("Copy as cURL")
        surf.find("Network Options", "toggle button").click()
        time.sleep(0.5)
        surf.keys("space")  # (Preserve Log is the first)
        surf.keys("Esc")
        surf.go(self.web.url("/next"))
        surf.containing("/next", "list item")
        surf.containing("/data?first", "list item")
