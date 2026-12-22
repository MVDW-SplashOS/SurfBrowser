"""The developer tools."""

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

    def test_network(self):
        surf = self.surf
        surf.keys("F12")
        surf.point(surf.find("Network", "page tab"))
        self.page.js("fetch('/data').then(r => r.json()); 0")
        surf.point(surf.containing("/data", "list item"))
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
