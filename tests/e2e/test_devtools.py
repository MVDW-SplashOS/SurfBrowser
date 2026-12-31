"""The developer tools."""

import base64
import json
import os
import time

from surf import S, SurfTest, own_cef, until


def press(surf, name, role=None):
    """Presses what is made anew now and then (a rule, when it changes)."""
    time.sleep(0.5)
    until(f"{name} to work", lambda: surf.find(name, role).click() or True)


def unfold(surf, now):
    """The choices of the list whose choice begins with this now."""
    time.sleep(0.5)
    surf.find(lambda n: n.startswith(now), "toggle button").click()
    time.sleep(0.5)


def reach(surf, name, role=None):
    """Scrolls the panel down until that is in sight."""
    height = surf.input.geometry(surf.input.windows()[0])[3]
    for _ in range(80):
        widget = surf.find(name, role)
        if 0 < widget.spot()[1] < height - 40:
            break
        surf.point(surf.find("Developer Tools"), 5, dy=300)
        time.sleep(0.1)
    return widget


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
        surf.point(surf.find("Details", "page tab"))
        surf.containing("Role: paragraph")
        surf.containing("None of its own")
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
        # (each but the first, which opens a dialog, and Pause When, the fifth.
        # A scrolled list tells its rows' places a few pixels off: this one,
        # or the one above it)
        there = page.js("document.body.children.length")
        for steps in (1, 2, 3, 5):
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

        def chosen():
            # (again: the list may just be read anew)
            surf.point(surf.find(lambda n: n.endswith("/kept"), "list item"), dy=5)
            time.sleep(1)
            return any("kept text" in w.text for w in surf.all(role="text") if w.text)

        until("its text", chosen)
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
        surf.containing("Long Tasks")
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
        surf.point(surf.find("+25"))
        # one of them, and what keeps it
        surf.point(surf.find(lambda n: n.startswith("Leaked @"), "label"), dy=8)
        surf.containing("kept of ")

    def test_a_load(self):
        surf = self.surf
        surf.point(surf.find("Performance", "page tab"))
        surf.click("Record Loading")
        surf.containing("Busy for", wait=40)
        self.assertGreater(self.page.js("performance.now()"), 0)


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


VLQ = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"


def source_map(lines):
    """One that says line n of the script is line lines[n] of the source."""
    def number(n):
        n = n << 1 if n >= 0 else -n << 1 | 1
        out = ""
        while True:
            n, digit = n >> 5, n & 31
            out += VLQ[digit | (32 if n else 0)]
            if not n:
                return out

    before, mappings = 0, []
    for line in lines:
        mappings.append("A" + "A" + number(line - before) + "A")
        before = line
    return ";".join(mappings)


class SourcesTest(SurfTest):
    """Breakpoints with a condition, those that write, and scripts as they
    were written."""

    ORIGINAL = "// written like this\ntype Sum = number;\nexport function total(a: Sum) {\n  const b: Sum = a * 2;\n  return b;\n}\n"
    pages = {
        "/": "<!doctype html><title>Written</title><script src=/a.js></script><script src=/min.js></script>",
        "/a.js": ("text/javascript", "function step(n) {\n  const double = n * 2;\n  return double;\n}\n"),
        "/min.js": ("text/javascript", "function total(a) {\nvar b = a * 2;\nreturn b;\n}\n//# sourceMappingURL=/min.js.map"),
        "/min.js.map": ("application/json", json.dumps({
            "version": 3, "sources": ["written.ts"], "sourcesContent": [ORIGINAL], "names": [],
            "mappings": source_map([2, 3, 4, 5])})),
    }  # fmt: skip

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Sources", "page tab"))
        self.addCleanup(self.surf.keys, "F12")

    def show(self, name, text):
        """The file of that name."""
        surf = self.surf
        source = surf.find("Source")
        for _ in range(4):
            if text in source.text:
                break
            unfold(surf, ("a.js", "min.js", "written.ts"))
            surf.type(name)
            time.sleep(0.5)
            surf.keys("Down")
            surf.keys("Enter")
            time.sleep(0.7)
        until("the script", lambda: text in source.text)
        surf.point(source)
        surf.keys("Ctrl+Home")

    def condition(self, line, kind, expression):
        surf = self.surf
        for _ in range(line - 1):
            surf.keys("Down")
        surf.keys("Ctrl+Alt+b")
        field = until("the field", lambda: surf.fields("Expression"))[0]
        if kind:
            unfold(surf, "Pause When")
            surf.keys("Down")
            surf.keys("Enter")
            time.sleep(0.5)
        field.write(expression)
        surf.click("Set Breakpoint")

    def test_a_condition(self):
        surf, page = self.surf, self.page
        self.show("a.js", "function step")
        self.condition(3, 0, "double > 10")
        surf.containing("a.js:3  when double > 10")
        page.js("setTimeout(() => { for (let i = 0; i < 9; i++) step(i); window.done = 1 }); 0")
        surf.containing("Paused on breakpoint")
        surf.containing("double: 12")
        surf.click("Remove Breakpoint")
        surf.click("Resume")
        until("it to go on", lambda: page.js("window.done") == 1)

    def test_one_that_writes(self):
        surf, page = self.surf, self.page
        self.show("a.js", "function step")
        self.condition(3, 1, "'it is', double")
        surf.containing("a.js:3  writes")
        time.sleep(0.5)
        self.assertEqual(page.js("step(21)"), 42)
        surf.point(surf.find("Console", "page tab"))
        surf.containing("it is")
        surf.point(surf.find("Sources", "page tab"))
        surf.click("Remove Breakpoint")

    def test_as_it_was_written(self):
        surf, page = self.surf, self.page
        self.show("written.ts", "type Sum = number")
        for _ in range(4):
            surf.keys("Down")
        surf.keys("Ctrl+b")
        surf.containing("written.ts:5")
        page.js("setTimeout(() => { window.got = total(4) }); 0")
        surf.containing("Paused on breakpoint")
        surf.containing("written.ts:5")
        surf.containing("b: 8")
        surf.click("Remove Breakpoint")
        surf.click("Resume")
        until("it to go on", lambda: page.js("window.got") == 8)


class EndedMeanwhileTest(SurfTest):
    """Surf ends while its tools hold the page."""

    pages = {
        "/": "<!doctype html><title>Held</title><script src=/a.js></script>",
        "/a.js": ("text/javascript", "function step(n) {\n  debugger;\n  return n;\n}\n"),
    }

    def setUp(self):
        if self.surf.process is None:
            self.surf.start()
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Sources", "page tab"))
        until("the script", lambda: "function step" in self.surf.find("Source").text)

    def test_paused(self):
        self.page.js("setTimeout(() => step(1)); 0")
        self.surf.containing("Paused")
        self.surf.end()

    def test_while_a_condition_is_typed(self):
        self.surf.point(self.surf.find("Source"))
        self.surf.keys("Ctrl+Home")
        self.surf.keys("Ctrl+Alt+b")
        until("the field", lambda: self.surf.fields("Expression"))
        self.surf.end()


class OtherSiteTest(SurfTest):
    """A frame of another site and a worker, which run apart from the page."""

    pages = {
        "/": lambda request: "<!doctype html><title>Around</title><p>outside</p>"
        f"<iframe id=f width=300 height=150 src='http://127.0.0.1:{request.server.server_port}/in'></iframe>"
        "<script>new Worker('/worker.js')</script>",
        "/in": "<!doctype html><title>Inside</title><style>b { color: rgb(1, 2, 3) }</style><b id=b>within</b><script src=/in.js></script>",
        "/in.js": ("text/javascript", "localStorage.setItem('theirs', 'kept');\nconsole.log('said inside');\n"
                   "function inner(n) {\n  return n + 1;\n}\naddEventListener('message', () => { document.title = inner(1) });\n"),
        "/worker.js": ("text/javascript", "console.log('said by the worker'); fetch('/asked');"),
        "/asked": ("text/plain", "ok"),
    }  # fmt: skip

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.find("Close DevTools (F12)")
        self.addCleanup(self.surf.keys, "F12")

    def test_its_elements(self):
        surf = self.surf
        enter(surf, "Find Text, Selector or XPath", "b#b")
        surf.containing("color: rgb(1, 2, 3)")

    def test_inspected_there(self):
        surf = self.surf
        surf.click("Close DevTools (F12)")
        surf.gone("Close DevTools (F12)")
        x, y = surf.spot(self.page, "#f")
        rect = self.page.js("(r => [r.width / 2, r.height / 2])(f.getBoundingClientRect())")
        surf.input.click(x - rect[0] + 28, y - rect[1] + 20, 3)
        surf.menu("ctx.inspect")
        surf.containing("color: rgb(1, 2, 3)")

    def test_its_console(self):
        surf = self.surf
        surf.point(surf.find("Console", "page tab"))
        surf.containing("said inside")
        surf.containing("said by the worker")
        unfold(surf, "top")
        surf.keys("Down")
        surf.keys("Enter")
        surf.find(lambda n: "127.0.0.1" in n, "toggle button")
        time.sleep(0.5)
        enter(surf, "JavaScript", "document.title + '!'")
        surf.containing("Inside!")

    def test_its_scripts(self):
        surf = self.surf
        surf.point(surf.find("Console", "page tab"))
        surf.containing("said inside")
        press(surf, "in.js:2", "button")
        source = surf.find("Source")
        until("the script", lambda: "function inner" in source.text)
        surf.point(source)
        surf.keys("Ctrl+Home")
        for _ in range(3):
            surf.keys("Down")
        surf.keys("Ctrl+b")
        surf.containing("in.js:4")
        time.sleep(0.5)
        self.page.js("f.contentWindow.postMessage(1, '*'); 0")
        surf.containing("Paused on breakpoint")
        surf.containing("n: 1")
        surf.click("Remove Breakpoint")
        surf.click("Resume")
        surf.gone(lambda n: n.startswith("Paused"))

    def test_what_it_keeps_and_asks(self):
        surf = self.surf
        surf.point(surf.find("Network", "page tab"))
        surf.click("Reload Page", "button")
        for path in ("/in.js", "/asked"):
            surf.find(lambda n, path=path: n.endswith(path), "list item")
        surf.point(surf.find("Application", "page tab"))
        unfold(surf, "http://localhost")
        surf.keys("Down")
        surf.keys("Enter")
        surf.find(lambda n: "127.0.0.1" in n, "toggle button")
        surf.find("theirs", "list item")


class DeviceTest(SurfTest):
    """The page as others have it."""

    pages = {
        "/": "<!doctype html><title>Sized</title><meta name=viewport content='width=device-width'><style>body { margin: 0 }"
        "button { width: 200px; height: 100px; margin: 60px }</style><button id=b>Touch</button><script>"
        "window.touches = 0; window.clicks = 0; addEventListener('touchstart', () => touches++); b.onclick = () => clicks++</script>"
    }

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.origin = self.surf.origin(self.page)
        self.surf.keys("F12")
        self.addCleanup(self.closed)
        self.surf.point(self.surf.find("Device", "page tab"))

    def closed(self):
        if self.surf.all("Close DevTools (F12)"):
            self.surf.click("Close DevTools (F12)")
            self.surf.gone("Close DevTools (F12)")

    def pick(self, name, option, steps):
        surf = self.surf
        surf.point(reach(surf, name, "combo box"))
        time.sleep(0.6)
        for _ in range(steps):
            surf.keys("Down")
        surf.keys("Enter")
        surf.containing(option)

    def test_a_phone(self):
        surf, page = self.surf, self.page
        time.sleep(0.5)
        room = page.js("[innerWidth, innerHeight]")
        self.pick("Device", "iPhone 15 Pro", 3)
        until("its size", lambda: page.js("[innerWidth, innerHeight, devicePixelRatio]") == [393, 852, 3])
        self.assertTrue(page.js("matchMedia('(pointer: coarse)').matches"))
        surf.point(surf.find("Reload Page", "button"))
        until("what it says", lambda: "iPhone" in page.js("navigator.userAgent"))
        until("the page", lambda: page.js("document.readyState") == "complete" and page.js("innerWidth") == 393)
        time.sleep(1)
        # a press lands where the page draws it, however small that is (it is
        # in the middle of the place it had)
        scale = min(1, room[0] / 393, room[1] / 852)
        x, y = page.js("(r => [r.x + r.width / 2, r.y + r.height / 2])(b.getBoundingClientRect())")
        left, top = (max(0, (space - size * scale) / 2) for space, size in zip(room, (393, 852)))
        surf.input.click(self.origin[0] + left + x * scale, self.origin[1] + top + y * scale)
        until("a touch", lambda: page.js("touches") > 0 and page.js("clicks") > 0)
        surf.point(surf.find("Turn It"))
        until("it turned", lambda: page.js("[innerWidth, innerHeight]") == [852, 393])
        surf.click("Close DevTools (F12)")
        until("the window's size", lambda: page.js("innerWidth") >= room[0] and "iPhone" not in page.js("navigator.userAgent"))
        self.assertFalse(page.js("matchMedia('(pointer: coarse)').matches"))

    def test_surroundings(self):
        surf, page = self.surf, self.page
        self.pick("Colors", "Dark", 2)
        until("dark", lambda: page.js("matchMedia('(prefers-color-scheme: dark)').matches"))
        self.pick("Processor", "2 Times Slower", 1)
        self.pick("Place", "Amsterdam", 2)
        zone = surf.fields("Time Zone (Asia/Tokyo)")[0]
        surf.point(reach(surf, "Time Zone (Asia/Tokyo)", "text"))
        zone.write("Pacific/Auckland")
        surf.keys("Enter")
        until("the zone", lambda: page.js("Intl.DateTimeFormat().resolvedOptions().timeZone") == "Pacific/Auckland")
        surf.click("Close DevTools (F12)")
        until("its own", lambda: page.js("Intl.DateTimeFormat().resolvedOptions().timeZone") != "Pacific/Auckland")


class AuditTest(SurfTest):
    """What is wrong with a page."""

    pages = {
        "/": "<title></title><body style='background: white'><p id=faint style='color: #bbb'>faint words</p><img src=/a.svg>"
        "<input id=i><button id=nameless></button><a href=/x>click here</a>",
        "/a.svg": ("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='3'/>"),
        "/good": "<!doctype html><html lang=en><title>Good</title><meta name=description content='A good page'>"
        "<meta name=viewport content='width=device-width'><body style='background: white; color: black'><h1>Good</h1><p>A page.",
    }

    def audit(self, path):
        surf = self.surf
        surf.go(self.web.url(path))
        surf.keys("F12")
        self.addCleanup(surf.keys, "F12")
        surf.find("Audit", "page tab").click()
        surf.click("Reload and Audit")
        surf.containing("Judged as a computer’s page", wait=60)

    def test_a_bad_page(self):
        surf = self.surf
        self.audit("/")
        for text in ("Images have a text (1)", "Buttons have a name (1)", "Fields have a label (1)", "The page says its language (1)",
                     "Links say where they go (1)", "The page has a doctype (1)"):  # fmt: skip
            surf.containing(text)
        surf.point(reach(surf, "Texts stand out from what is behind them (1)", "label"))
        press(surf, lambda n: n.endswith(" : 1  #faint") and n[0] == "1", "button")
        surf.containing("color: #bbb")
        self.assertTrue(surf.find("Elements", "page tab").has(S.SELECTED))

    def test_a_good_page(self):
        self.audit("/good")
        until("its scores", lambda: len(self.surf.all("100")) >= 3)


PANEL = """
const say = m => chrome.storage.local.set(m);
chrome.devtools.inspectedWindow.eval('document.title', title => {
  chrome.devtools.panels.create('Tester ' + title, '/icon.png', '/panel.html', panel => {
    panel.onShown.addListener(w => { w.document.body.append('shown to ' + chrome.devtools.panels.themeName.length) });
  });
});
chrome.devtools.panels.elements.createSidebarPane('Tester Pane', pane => {
  const tell = () => pane.setExpression('({chosen: $0 && $0.id})', 'Chosen');
  tell();
  chrome.devtools.panels.elements.onSelectionChanged.addListener(tell);
});
chrome.devtools.network.onNavigated.addListener(url => { document.title = 'at ' + url });
chrome.devtools.network.onRequestFinished.addListener(r => r.getContent(text => { if (r.request.url.endsWith('/asked')) document.title = 'got ' + text }));
"""


@own_cef
class ExtensionPanelTest(SurfTest):
    """A panel an extension adds, and what it gets to know."""

    pages = {"/": "<title>Host</title><p id=p>text", "/asked": ("text/plain", "an answer"), "/two": "<title>Two</title>"}
    FILES = {
        "manifest.json": json.dumps({"manifest_version": 3, "name": "Paneller", "version": "1", "devtools_page": "dev.html",
                                     "permissions": ["storage"], "host_permissions": ["<all_urls>"],
                                     "content_scripts": [{"matches": ["<all_urls>"], "js": ["content.js"]}]}),
        "dev.html": "<title>dev</title><script src=dev.js></script>",
        "dev.js": PANEL,
        "content.js": "window.secret = 'in its own world'",
        "panel.html": "<title>panel</title><body style='background: white'><p id=out>empty</p><script src=panel.js></script>",
        "panel.js": "chrome.devtools.inspectedWindow.eval('secret', {useContentScriptContext: true}, (v, e) => { out.textContent = v ?? JSON.stringify(e) });"
        "chrome.devtools.inspectedWindow.eval('nothing.here', (v, e) => { document.title = String(e.isException) });"
        "window.tab = chrome.devtools.inspectedWindow.tabId",
        "icon.png": base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="),
    }  # fmt: skip

    @classmethod
    def before(cls):
        cls.folder = cls.surf.path("paneller")
        os.makedirs(cls.folder)
        for name, text in cls.FILES.items():
            with open(os.path.join(cls.folder, name), "wb") as f:
                f.write(text if isinstance(text, bytes) else text.encode())

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        surf = cls.surf
        surf.do("win.extensions")
        surf.point(surf.find("Load from Folder…", "list item"))
        surf.choose_file(cls.folder)
        surf.find("Paneller")
        surf.close("Extensions")

    def its_page(self):
        return self.surf.page(until("its page", lambda: next(
            (t["url"] for t in self.surf.targets() + self.surf.targets("other") if t["url"].endswith("/dev.html")), None)))  # fmt: skip

    def test_a_panel(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.keys("F12")
        tab = surf.find("Tester Host", "page tab")
        time.sleep(1)  # (the row makes room for it)
        tab.click()  # (which may be out of sight)
        dev = self.its_page()
        frame = "document.querySelector('iframe').contentWindow"
        until("the panel", lambda: "in its own world" in (dev.js(f"{frame}?.document.body?.innerText ?? ''") or ""))
        self.assertIn("shown to ", dev.js(f"{frame}.document.body.innerText"))
        until("the error", lambda: dev.js(f"{frame}.document.title") == "true")
        self.assertGreater(dev.js(f"{frame}.tab"), 0)
        until("it drawn", lambda: dev.js("innerWidth") > 200 and dev.js("document.visibilityState") == "visible")
        page.js("fetch('/asked'); 0")
        until("the request", lambda: dev.js("document.title") == "got an answer")
        surf.point(surf.find("Elements", "page tab"))
        enter(surf, "Find Text, Selector or XPath", "#p")
        surf.point(surf.find("Tester Pane", "page tab"))
        surf.containing("Chosen")
        surf.containing('"p"')
        surf.go(self.web.url("/two"))
        until("the other page", lambda: dev.js("document.title").endswith("/two"))
        surf.keys("F12")
        until("its page gone", lambda: not any(t["url"].endswith("/dev.html") for t in surf.targets() + surf.targets("other")))


class ConsoleSelectionTest(SurfTest):
    """Messages of the Console, selected and copied."""

    pages = {
        "/": "<title>Says</title><link rel=icon href=data:,><textarea id=t></textarea><script src=/a.js></script>",
        "/a.js": ("text/javascript", "console.log('first of all');\nconsole.error('an error here');\nconsole.log('the third');\n"
                  "console.warn('the last');\n"),
    }  # fmt: skip
    ALL = ["a.js:1 first of all", "a.js:2 an error here", "a.js:3 the third", "a.js:4 the last"]

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("Ctrl+Shift+j")
        self.surf.containing("the last")
        time.sleep(0.5)
        self.addCleanup(self.surf.keys, "F12")

    def spot(self, text, dx=2):
        """A place in a message's text, from its start, on the screen."""
        surf = self.surf
        e = surf.containing(text, "label").place()
        ox, oy = surf.input.geometry(surf.input.windows()[-1])[:2]
        # (GTK leaves out the padding of what is around it, see Surf.point)
        return ox + e.x + 12 + dx, oy + e.y + 12 + e.height / 2

    def drag(self, a, b):
        self.surf.input.drag(*a, *b)
        time.sleep(0.4)

    def copied(self):
        """What Ctrl+C copies."""
        self.surf.keys("Ctrl+c")
        return self.pasted()

    def pasted(self):
        """The clipboard, pasted into the page (older GTKs do not tell what
        is in the prompt)."""
        surf, page = self.surf, self.page
        time.sleep(0.3)
        page.js("t.value = ''; 0")
        # (next to the panel it is not where press() looks for it)
        surf.press(page, "#t")
        page.js("t.focus(); 0")
        surf.keys("Ctrl+v")
        try:
            until("the text", lambda: page.js("t.value"), 5)
        except AssertionError:
            return []
        return page.js("t.value").splitlines()

    def menu(self, entry):
        """The right-click menu's entry of that number, from 0 (it opens on
        the first). With the keyboard: not every GTK tells the accessibility
        bus what is in there."""
        self.surf.input.click(*self.spot("the third"), 3)
        time.sleep(0.7)
        for _ in range(entry):
            self.surf.keys("Down")
        self.surf.keys("Enter")
        time.sleep(0.7)

    def test_from_one_message_into_others(self):
        self.drag(self.spot("first of all"), self.spot("the third", 40))
        self.assertEqual(self.copied(), self.ALL[:3])
        # upwards, begun in an error
        self.drag(self.spot("an error here", 40), self.spot("first of all", 10))
        self.assertEqual(self.copied(), self.ALL[:2])

    def test_next_to_the_text(self):
        # (from an error's icon, and from the empty room behind its text)
        self.drag(self.spot("an error here", -16), self.spot("an error here", 60))
        self.assertEqual(self.copied(), self.ALL[1:2])
        self.drag(self.spot("an error here", 200), self.spot("the last", 200))
        self.assertEqual(self.copied(), self.ALL[1:])

    def test_a_part_of_a_message(self):
        self.drag(self.spot("an error here"), self.spot("an error here", 200))
        self.assertEqual(self.copied(), ["an error here"])

    def test_everything(self):
        surf = self.surf
        surf.input.click(*self.spot("an error here"))
        surf.keys("Ctrl+a")
        time.sleep(0.3)
        self.assertEqual(self.copied(), self.ALL)

    def test_past_the_edge(self):
        """The list scrolls on, as long as the mouse is held there."""
        surf = self.surf
        self.page.js("for (let i = 0; i < 80; i++) console.log('number ' + i + '.'); 0")
        x, y = self.spot("number 79.")
        time.sleep(0.5)
        x, y = self.spot("number 79.")
        surf.input.move(x, y)
        surf.input.button(1, 1)
        top = self.surf.fields("Filter")[0].spot()[1]
        for at in (y - 60, y - 200, top):
            surf.input.move(x, at)
            time.sleep(0.1)
        time.sleep(5)
        surf.input.button(1, 0)
        copied = self.copied()
        self.assertEqual((len(copied), copied[0]), (84, self.ALL[0]))

    def test_the_menu(self):
        self.menu(0)
        self.assertEqual(self.pasted(), self.ALL[2:3])
        self.menu(1)
        self.assertEqual(self.copied(), self.ALL)
        self.menu(2)
        self.surf.gone("the third")


class PausesTest(SurfTest):
    """Pauses on requests, events and changes to an element."""

    pages = {
        "/": "<!doctype html><title>Pauses</title><body><p id=p>text</p><button id=b>press</button>"
        "<script src=/a.js></script>",
        "/a.js": ("text/javascript", "b.onclick = () => { window.pressed = 1 };\n"
                  "function ask() {\n  return fetch('/data/list');\n}\n"
                  "function change() {\n  p.className = 'new';\n  window.changed = 1;\n}\n"),
        "/data/list": ("application/json", "[]"),
    }  # fmt: skip

    def setUp(self):
        self.page = self.surf.go(self.web.url("/"))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Sources", "page tab"))
        until("the script", lambda: "function ask" in self.surf.find("Source").text)
        self.addCleanup(self.surf.keys, "F12")

    def resume(self):
        self.surf.click("Resume")
        self.surf.gone(lambda n: n.startswith("Paused"))

    def test_a_request(self):
        surf, page = self.surf, self.page
        enter(surf, "Part of a Request’s Address", "data/")
        surf.containing("Requests with data/")
        page.js("setTimeout(() => ask().then(() => window.asked = 1)); 0")
        surf.containing("Paused on a request: ")
        surf.containing("ask  a.js:3")
        self.resume()
        until("the answer", lambda: page.js("window.asked") == 1)
        surf.click("Do Not Pause on This")
        surf.gone("Requests with data/")
        time.sleep(0.5)
        page.js("window.asked = 0; setTimeout(() => ask().then(() => window.asked = 2)); 0")
        until("the answer", lambda: page.js("window.asked") == 2)

    def test_an_event(self):
        surf, page = self.surf, self.page
        surf.find("Events to Pause On", "toggle button").click()
        time.sleep(0.5)
        # (Mouse is the first there, click the first in it)
        surf.keys("Enter")
        surf.find("click", "check box")
        surf.keys("Tab")
        surf.keys("space")
        surf.keys("Esc")
        surf.containing("Events (1)")
        page.js("setTimeout(() => b.click()); 0")
        surf.containing("Paused on event: click")
        self.resume()
        until("the click", lambda: page.js("window.pressed") == 1)

    def test_an_element(self):
        surf, page = self.surf, self.page
        surf.point(surf.find("Elements", "page tab"))
        enter(surf, "Find Text, Selector or XPath", "body > p")
        surf.containing("1 of 1")
        time.sleep(1)
        # (Pause When is the fifth. With the keyboard: not every GTK tells the
        # accessibility bus what is in there, nor begins at the same entry.
        # The others there do not mind a new class)
        # (nor where a row is: see test_an_elements_menu)
        for dy, steps in ((8, 1), (8, 2), (8, 3), (0, 1), (0, 2), (0, 3)):
            surf.point(surf.find("Elements", "page tab"))
            surf.point(surf.containing("<p id="), 3, dy=dy)
            time.sleep(0.5)
            for _ in range(4):
                surf.keys("Down")
            surf.keys("Enter")
            time.sleep(1)
            for _ in range(steps):
                surf.keys("Down")
            surf.keys("Enter")
            time.sleep(0.7)
            surf.point(surf.find("Sources", "page tab"))
            time.sleep(0.7)
            if surf.all(lambda n: "attributes of <p#p>" in n):
                break
        surf.containing("attributes of <p#p>")
        page.js("setTimeout(change); 0")
        surf.containing("Paused: an element’s attribute changes")
        surf.containing("change  a.js:6")
        self.resume()
        until("the change", lambda: page.js("window.changed") == 1)


class EditedFilesTest(SurfTest):
    """Scripts, style sheets and pages changed in Sources."""

    pages = {
        "/": "<!doctype html><title>Files</title><link rel=stylesheet href=/s.css><p id=p>text</p><script src=/a.js></script>",
        "/a.js": ("text/javascript", "function answer() {\n  return 41;\n}\n"),
        "/s.css": ("text/css", "p { color: rgb(1, 1, 1) }\n"),
        "/page": "<!doctype html><title>Page</title><p id=p>as it was</p><script>window.ran = 1</script>",
    }  # fmt: skip

    def open(self, path, text):
        self.page = self.surf.go(self.web.url(path))
        self.surf.keys("F12")
        self.surf.point(self.surf.find("Sources", "page tab"))
        self.source = self.surf.find("Source")
        until("the file", lambda: text in self.source.text)
        self.addCleanup(self.surf.keys, "F12")

    def edit(self, old, new):
        surf = self.surf
        surf.click("Edit This File")
        until("it to be editable", lambda: surf.all("Apply"))
        self.source.write(self.source.text.replace(old, new))
        surf.point(self.source)
        surf.keys("Ctrl+s")

    def test_a_script(self):
        surf = self.surf
        self.open("/", "return 41")
        page = self.page
        self.edit("41", "42")
        until("the new script", lambda: page.js("window.answer && answer()") == 42)
        surf.find("Undo Changes and Reload")
        # one that is none
        self.edit("return", "return return")
        surf.containing("Line 2: SyntaxError")
        surf.click("Cancel")
        until("the script as it was", lambda: "return 42" in self.source.text)
        self.edit("42", "43")
        until("the next script", lambda: page.js("window.answer && answer()") == 43)
        # it stays when the page loads again
        page.js("window.old = 1; location.reload(); 0")
        until("the page", lambda: page.js("!window.old && window.answer && answer()") == 43)
        until("the file again", lambda: "return 43" in self.source.text)
        surf.click("Undo Changes and Reload")
        until("the script that is sent", lambda: page.js("window.answer && answer()") == 41)

    def test_a_style_sheet(self):
        surf = self.surf
        self.open("/", "return 41")
        page = self.page
        unfold(surf, "a.js")
        surf.type("s.css")
        time.sleep(0.5)
        surf.keys("Down")
        surf.keys("Enter")
        until("the styles", lambda: "color" in self.source.text)
        self.edit("1, 1, 1", "7, 8, 9")
        color = lambda: page.js("getComputedStyle(p).color")  # noqa: E731
        until("the color", lambda: color() == "rgb(7, 8, 9)")
        page.js("location.reload(); 0")
        time.sleep(1)
        until("the color again", lambda: color() == "rgb(7, 8, 9)")

    def test_a_page(self):
        self.open("/page", "as it was")
        self.edit("as it was", "as it is now é")
        until("the page", lambda: self.page.js("document.body && p.textContent") == "as it is now é")


class CoverageTest(SurfTest):
    """How much of its files a page uses."""

    pages = {
        "/": "<!doctype html><title>Used</title><link rel=stylesheet href=/s.css><p id=p>text</p><script src=/a.js></script>",
        "/a.js": ("text/javascript", "function used() { return 1 }\nfunction never() { return 'nobody asks for this' }\nused();\n"),
        "/s.css": ("text/css", "p { color: red }\n.nowhere { color: blue; background: green }\n"),
    }  # fmt: skip

    def test_a_page(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.keys("F12")
        self.addCleanup(surf.keys, "F12")
        surf.find("Coverage", "page tab").click()
        surf.click("Reload and Record")
        surf.containing("Recording")
        time.sleep(2)
        surf.click("Stop")
        surf.containing("was not used (")
        for name in ("a.js", "s.css"):
            surf.find(name)
        shares = [w.name for w in surf.all(lambda n: "% not used" in n, "label")]
        self.assertEqual(len(set(shares)), 2, shares)
        self.assertFalse(any(" 0 %" in s or "100 %" in s for s in shares), shares)
        surf.point(surf.find("s.css"))
        source = surf.find("Source")
        until("the styles", lambda: ".nowhere" in source.text)


class AnimationsTest(SurfTest):
    """What moves in a page."""

    pages = {
        "/": "<!doctype html><title>Moves</title><style>@keyframes slide { to { margin-left: 100px } }"
        ".go { animation: slide 4s linear infinite }</style><p id=p>text</p>",
    }  # fmt: skip

    def test_an_animation(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.keys("F12")
        self.addCleanup(surf.keys, "F12")
        surf.find("Animations", "page tab").click()
        time.sleep(1)
        page.js("p.className = 'go'; 0")
        row = surf.find("Animation slide")
        surf.containing("4000 ms, for ever, linear")
        surf.point(row)
        surf.find("Play Again")
        moment = "p.getAnimations()[0]"
        scale = surf.find("Moment", "slider")
        surf.point(scale)
        until("it to stand still", lambda: page.js(f"{moment}.playState") == "paused")
        surf.click("Play Again")
        until("it to move", lambda: page.js(f"{moment}.playState") == "running")
        surf.click("Show Element")
        surf.containing("<p id=")
