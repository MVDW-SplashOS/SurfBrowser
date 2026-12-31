"""Whether a page loads, and what Stop does."""

import time

from surf import SurfTest, own_cef, until


def never(request):
    time.sleep(60)
    return "late"


@own_cef
class LoadingTest(SurfTest):
    @classmethod
    def before(cls):
        def framed(title, then):
            return f"""<title>{title}</title><script>
                onload = () => setTimeout(() => {{
                    const f = document.createElement('iframe')
                    f.src = 'http://127.0.0.1:{cls.web.port}/half'
                    document.body.append(f)
                    setTimeout(() => {{ {then}; document.title = '{title} Done' }}, 1200)
                }}, 100)</script><body>"""

        cls.web.pages.update({
            "/": "<title>First</title>", "/two": "<title>Two</title>",
            "/never": never, "/half": "<title>Half</title><p>Half</p><img src=/never>",
            "/removed": framed("Removed", "f.remove()"), "/slow-frame": framed("Slow", ""),
            "/nothing": (204, {}, ""), "/file": (200, {"content-disposition": "attachment"}, ("application/zip", b"PK")),
        })  # fmt: skip

    def open(self, path, title):
        self.surf.enter(self.web.url(path))
        until(title, lambda: self.surf.tabs() == [title])

    def done(self):
        self.surf.find("Reload", "button")
        self.surf.gone("Stop", "button")

    def test_frame_removed_while_it_loads(self):
        """As pages do with ads: CEF never said that the load was over, and
        Stop did nothing as there was nothing left to stop."""
        self.open("/removed", "Removed Done")
        self.done()

    def test_frame_that_does_not_load(self):
        """The page is there: only a frame it added later is not."""
        self.open("/slow-frame", "Slow Done")
        self.done()
        # (and leaving it counts again)
        self.surf.enter(self.web.url("/never"))
        self.surf.find("Stop", "button")
        self.surf.click("Stop", "button")
        self.done()

    def test_stop(self):
        self.open("/two", "Two")
        self.done()
        for path, title in (("/never", "Two"), ("/half", "Half")):
            self.surf.enter(self.web.url(path))
            self.surf.find("Stop", "button")
            until(title, lambda title=title: self.surf.tabs() == [title])
            time.sleep(1)
            self.surf.find("Stop", "button")  # (it goes on until then)
            self.surf.click("Stop", "button")
            self.done()
        self.open("/two", "Two")
        self.done()

    def test_no_page_comes(self):
        self.open("/two", "Two")
        for path in ("/nothing", "/file"):
            self.surf.enter(self.web.url(path))
            until(path, lambda path=path: any(path in r[1] for r in self.web.requests))
            time.sleep(1)
            self.done()
