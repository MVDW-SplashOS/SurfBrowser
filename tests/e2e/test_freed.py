"""What was closed is given back: a window kept by one of its own callbacks
stays in memory, with all its widgets, until Surf ends."""

import re

from surf import SurfTest, until


class FreedTest(SurfTest):
    pages = {"/": "<title>Shop</title><p>Shop"}

    def shown(self):
        return re.findall(r"(window\S* ?\w*): shown", self.surf.output())

    def closed(self, keys, *dialogs):
        surf = self.surf
        first, *_ = before = self.shown()
        surf.keys(keys)
        window = until("the second window", lambda: self.shown()[len(before) :])[0]
        for dialog in dialogs:
            surf.do(f"win.{dialog}")
            until(f"the {dialog} dialog", lambda: surf.all(role="dialog"))
            surf.keys("Escape")
            until(f"the {dialog} dialog to close", lambda: not surf.all(role="dialog"))
        surf.keys("Ctrl+t")
        surf.keys("Ctrl+w")
        surf.keys("Ctrl+w")
        until("its widgets to go", lambda: f"{window}: freed" in surf.output())
        self.assertNotIn(f"{first}: freed", surf.output())

    def test_a_window(self):
        self.closed("Ctrl+n")

    def test_a_private_window(self):
        self.closed("Ctrl+Shift+n")

    def test_a_window_with_dialogs(self):
        self.closed("Ctrl+n", "extensions", "import", "history", "bookmarks", "passwords", "settings")
