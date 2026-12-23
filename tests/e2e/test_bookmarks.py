"""The bookmarks dialog and bar."""

import json
import os
import time

from gi.repository import Atspi
from surf import SurfTest, until

HTML = """<!DOCTYPE NETSCAPE-Bookmark-file-1><TITLE>Bookmarks</TITLE><DL><p>
<DT><H3>Imported</H3><DL><p><DT><A HREF="https://in.example/">Inside</A></DL><p>
<DT><A HREF="https://out.example/">Outside</A></DL>"""


class BookmarksTest(SurfTest):
    pages = {"/": "<title>First</title>", "/two": "<title>Second</title>"}

    def kept(self):
        with open(os.path.join(self.surf.data, "bookmarks.json")) as f:
            return f.read()

    def pick(self, dialog, name):
        """An item of the dialog's menu."""
        w, a = next((w, a) for w in dialog.tree() for a in w.actions() if a.endswith("." + name))
        w.act(a)

    def test_import_edit_and_export(self):
        surf = self.surf
        surf.keys("Ctrl+Shift+o")
        file = surf.path("in.html")
        with open(file, "w") as f:
            f.write(HTML)
        dialog = surf.dialog("Bookmarks")
        self.pick(dialog, "import")
        surf.choose_file(file)
        until("them", lambda: "https://in.example/" in self.kept())
        for alert in surf.all("Close", "button"):
            if alert.showing:
                alert.click()
                break
        surf.find("Outside")
        surf.click("Edit", "button")
        surf.fields("Name")[-1].write("Renamed")
        surf.click("Save", "button")
        until("the name", lambda: "Renamed" in self.kept())
        surf.fields("Search Bookmarks")[0].write("outs")
        surf.fields("Search Bookmarks")[0].write("")
        out = surf.path("out.html")
        self.pick(dialog, "export")
        surf.fields("Name:")[0].write(out)
        surf.click("Save", "button")
        until("the file", lambda: os.path.exists(out) and "in.example" in open(out).read())
        for button in surf.all("Delete", "button")[:1]:
            button.click()
        surf.close("Bookmarks") if surf.all("Bookmarks", "dialog") else None


class ManagerTest(SurfTest):
    """The Bookmarks dialog: folders, menus, files it cannot read or write."""

    pages = {"/": "<title>First</title>"}
    pick, kept = BookmarksTest.pick, BookmarksTest.kept

    @classmethod
    def before(cls):
        os.makedirs(cls.surf.data)
        marks = [{"title": t, "url": f"https://{t.lower()}.example/", "folder": f} for t, f in (("One", ""), ("Two", "Fold"))]
        with open(os.path.join(cls.surf.data, "bookmarks.json"), "w") as f:
            json.dump({"bookmarks": marks, "folders": ["Fold"]}, f)

    def test_1_files(self):
        surf = self.surf
        surf.do("win.bookmarks")
        dialog = surf.dialog("Bookmarks")
        file = surf.path("nothing.html")
        with open(file, "w") as f:
            f.write("nothing")
        self.pick(dialog, "import")
        surf.choose_file(file)
        surf.answer("No Bookmarks in This File", "Close")
        with open(file, "w") as f:
            f.write('<A HREF="https://one.example/">One</A><A HREF="https://three.example/">Three</A>')
        for text in ("1 bookmark added. 1 was already there.", "2 were already there"):
            self.pick(dialog, "import")
            surf.choose_file(file)
            surf.answer(text, "Close")
        surf.close("Bookmarks")

    def test_2_folders(self):
        surf = self.surf
        surf.do("win.bookmarks")
        dialog = surf.dialog("Bookmarks")
        self.pick(dialog, "new-folder")
        surf.fields("Name")[-1].write("Fresh")
        surf.keys("Enter")
        until("it", lambda: "Fresh" in self.kept())
        surf.point(until("Fresh", lambda: dialog.all("Fresh", "label"))[0], dy=8)
        surf.find("No Bookmarks")
        surf.point(until("Fresh", lambda: dialog.all("Fresh", "label"))[0], 3, dy=8)
        surf.menu("folder.delete", close=False)
        until("it to go", lambda: "Fresh" not in self.kept())
        surf.point(until("Fold", lambda: dialog.all("Fold", "label"))[0], dy=8)
        until("Two", lambda: dialog.all("Two", "label"))[0]
        surf.fields("Search Bookmarks")[0].write("two")
        time.sleep(1)  # (the list is made again)
        surf.point(until("Two", lambda: dialog.all("Two", "label"))[0], 3, dy=8)
        surf.menu("bm.to-bar", close=False)
        until("it on the bar", lambda: '"folder":"Fold"' not in self.kept().replace(" ", ""))
        time.sleep(1)  # (the list is made again)
        surf.point(until("Two", lambda: dialog.all("Two", "label"))[0], dy=8)
        surf.gone("Bookmarks", "dialog")


class BookmarksBarTest(SurfTest):
    pages = BookmarksTest.pages
    kept = BookmarksTest.kept

    def test_the_bar(self):
        surf = self.surf
        surf.go(self.web.url("/two"))
        surf.keys("Ctrl+d")
        surf.click("New Folder")
        surf.fields("Name")[-1].write("My Folder")
        surf.click("Save", "button")
        until("the folder", lambda: "My Folder" in self.kept())
        surf.click("Done")
        surf.do("win.bookmarks-bar")
        surf.go(self.web.url("/"))
        surf.keys("Ctrl+d")
        surf.click("Done")
        until("both", lambda: "First" in self.kept() and "Second" in self.kept())
        time.sleep(0.5)
        # a middle click opens one in a new tab, when let go; not elsewhere
        x, y = next(b for b in surf.all(role="button") if b.name.startswith("First") and b.showing).spot()
        surf.input.move(x, y)
        for end, opens in ((y + 300, 0), (y, 1)):
            n = len(surf.tabs())
            surf.input.move(x, y)
            surf.input.button(2, 1)
            time.sleep(0.5)
            self.assertEqual(len(surf.tabs()), n)
            surf.input.move(x, end)
            surf.input.button(2, 0)
            time.sleep(0.7)
            self.assertEqual(len(surf.tabs()), n + opens)
        folder = surf.find("My Folder", "toggle button")
        folder.click()
        time.sleep(0.5)
        # one in it opens, and the list goes
        surf.point(next(b for b in surf.all(role="button") if b.name.startswith("Second") and b.showing), dy=8)
        surf.page(self.web.url("/two"))
        # its star takes it out again: an empty folder
        surf.keys("Ctrl+d")
        surf.click("Remove", "button")
        until("it gone", lambda: "Second" not in self.kept())
        folder = surf.find("My Folder", "toggle button")
        folder.click()
        surf.find("This folder is empty")
        surf.keys("Esc")
        surf.point(folder, 3)
        time.sleep(0.5)
        surf.menu("folder.rename")
        surf.fields("Name")[-1].write("Other Name")
        surf.click("Save", "button")
        until("the name", lambda: "Other Name" in self.kept())
        surf.point(surf.find("Other Name", "toggle button"), 3)
        time.sleep(0.5)
        surf.menu("folder.delete")  # (empty: without a question)
        until("it gone", lambda: "Other Name" not in self.kept())
        self.assertIsInstance(json.loads(self.kept()), dict)


class MenuTest(SurfTest):
    """The bookmarks in the main menu, with the keyboard."""

    pages = BookmarksTest.pages

    @classmethod
    def before(cls):
        os.makedirs(cls.surf.data, exist_ok=True)
        many = [{"title": f"Page {i}", "url": f"https://a.example/{i}", "folder": ""} for i in range(800)]
        inside = [{"title": "Inside", "url": "http://in.example/", "folder": "Things"}]
        with open(os.path.join(cls.surf.data, "bookmarks.json"), "w") as f:
            json.dump({"folders": ["Things"], "bookmarks": inside + many}, f)

    def focused(self):
        has = lambda w: w.node.get_state_set().contains(Atspi.StateType.FOCUSED)  # noqa: E731
        return [w for w in self.surf.window.tree() if has(w)]

    def folder(self):
        """Down to Bookmarks, there to the folder, and opens what is in it."""
        surf = self.surf
        started = time.time()
        surf.find("Main Menu", "toggle button").click()
        until("the menu", lambda: surf.all("Zoom Out", "button"))
        until("the focus", self.focused)
        self.assertLess(time.time() - started, 6)
        # past the zoom's buttons; New Window…, History, Downloads, Bookmarks
        for key in ("Down",) * 8 + ("Enter",) + ("Down",) * 4 + ("Enter", "Down"):
            surf.keys(key)
            time.sleep(0.3)
        self.assertEqual([w.role for w in self.focused()], ["menu item"])
        asked = len([r for r in self.web.requests if "in.example" in r[1]])
        surf.keys("Enter")
        until("the page", lambda: len([r for r in self.web.requests if "in.example" in r[1]]) > asked)

    def test_a_folder_that_changed(self):
        """It showed what was in it when the menu first opened."""
        surf = self.surf
        surf.go(self.web.url("/"))
        self.folder()
        surf.go(self.web.url("/"))
        file = os.path.join(surf.data, "bookmarks.json")
        surf.keys("Ctrl+d")
        surf.click("New Folder")
        surf.fields("Name")[-1].write("Zoo")
        surf.click("Save", "button")
        surf.click("Done")
        until("it kept", lambda: "Zoo" in open(file).read())
        self.folder()
        surf.keys("Ctrl+t")
        until("a new tab", lambda: len(surf.tabs()) == 2)
