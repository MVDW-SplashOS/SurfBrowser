"""Stop Page, when what hung is gone by then."""

import time

from surf import SurfTest, own_cef

FILL = "style='position:fixed;inset:0;width:100%;height:100%'"


@own_cef
class GoneFrameTest(SurfTest):
    pages = {"/frame": f"<button {FILL} onclick='for (;;);'>b</button>"}

    def test_surf_stays(self):
        """Another site's frame hangs and the page takes it out while the
        question is open: Stop Page then ended Surf."""
        surf = self.surf
        self.web.pages["/"] = f"""<title>With a frame</title>
            <iframe id=f {FILL} src='{self.web.url("/frame", "127.0.0.1")}'></iframe>"""
        # (one that is debugged is never said to hang)
        surf.go(self.web.url("/")).close()
        time.sleep(1)
        surf.input.click(640, 500)
        time.sleep(0.5)
        surf.input.click(640, 520)
        surf.keys("a")
        surf.find("Stop Page", "button", wait=60)
        page = surf.page(self.web.url("/"))
        page.js("document.getElementById('f').remove()")
        time.sleep(1)
        surf.click("Stop Page", "button")
        surf.gone("Stop Page", "button")
        time.sleep(1)
        self.assertIsNone(surf.process.poll())
        self.assertEqual(page.js("document.title"), "With a frame")
