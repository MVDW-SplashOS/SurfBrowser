"""Pages whose process ended, or would have."""

import json
import os
import signal
import time

from surf import SurfTest, own_cef, until

MOVES = """<title>Moves</title><body><script>
const wait = ms => new Promise(r => setTimeout(r, ms));
async function move(how) {
  let frame, w;
  if (how == 'popup') w = open('/in', '_blank', 'popup,width=300,height=300');
  else { frame = document.createElement('iframe'); frame.src = '/in'; document.body.append(frame); w = frame.contentWindow; }
  while (w.location.pathname != '/in' || w.document.readyState != 'complete') await wait(50);
  const theirs = document.querySelector('.theirs');
  w.document.body.append(theirs);
  theirs.dispatchEvent(new Event('ping'));
  const banners = w.document.querySelectorAll('#surf-cookie-banners').length;
  frame ? frame.remove() : w.close();
  await wait(500);
  return [theirs.dataset.pinged, banners];
}
</script>"""
CONTENT = """for (let i = 0; i < 2; i++) {
  const e = document.createElement('div');
  e.className = 'theirs';
  e.addEventListener('ping', () => { e.dataset.pinged = 'yes'; });
  document.body.append(e);
}"""


@own_cef
class ExtensionWorldTest(SurfTest):
    """A page moves a node an extension listens on into another document: the
    extension's world is made there while the page's script runs. What the
    cookie banner blocking listens for then ended the process when that
    document was left (a sign-in window that closed took its page along)."""

    pages = {"/": MOVES, "/in": "<title>In</title>In"}

    @classmethod
    def before(cls):
        folder, extensions = cls.surf.path("extension"), os.path.join(cls.surf.data, "extensions")
        os.makedirs(folder)
        os.makedirs(extensions)
        scripts = [{"matches": ["http://localhost/"], "js": ["content.js"]}]
        manifest = {"manifest_version": 3, "name": "Listener", "version": "1.0", "content_scripts": scripts}
        for name, text in (("manifest.json", json.dumps(manifest)), ("content.js", CONTENT)):
            with open(os.path.join(folder, name), "w") as f:
                f.write(text)
        with open(os.path.join(extensions, "registry.json"), "w") as f:
            json.dump({"extensions": [{"id": "abcdefghijklmnopabcdefghijklmnop", "path": folder, "enabled": True}]}, f)

    def test_the_page_stays(self):
        page = self.surf.go(self.web.url("/"))
        until("the extension", lambda: page.js("document.querySelectorAll('.theirs').length") == 2)
        for how in ("frame", "popup"):
            with self.subTest(how):
                # (the style: cookie banner blocking is at work there)
                self.assertEqual(page.js(f"move('{how}')", gesture=True), ["yes", 1])
        self.assertNotIn("TS_PROCESS_CRASHED", self.surf.output())


def descendants(pid):
    children = {}
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open(f"/proc/{p}/stat") as f:
                fields = f.read().rsplit(")", 1)[1].split()
        except OSError:
            continue
        children.setdefault(int(fields[1]), []).append((int(p), int(fields[11])))
    found, look = {}, [pid]
    while look:
        for p, used in children.get(look.pop(), []):
            found[p] = used
            look.append(p)
    return found


def busiest(pid):
    """The process under `pid` that uses the most of the CPU."""
    before = descendants(pid)
    time.sleep(1)
    after = descendants(pid)
    return max(after, key=lambda p: after[p] - before.get(p, after[p]))


class HungPageTest(SurfTest):
    pages = {"/": "<title>Busy</title><button id=b onclick='setTimeout(() => { for (;;); }, 1000)'>b</button>"}

    def test_it_ends_while_the_question_is_open(self):
        """Stopping the page then ended Surf."""
        surf = self.surf
        page = surf.go(self.web.url("/"))
        surf.press(page, "#b")
        page.close()  # (one that is debugged is never said to hang)
        time.sleep(1.5)
        surf.keys("a")
        surf.find("Stop Page", "button", wait=40)
        os.kill(busiest(surf.process.pid), signal.SIGKILL)
        until("the page's end", lambda: " ended: " in surf.output())
        surf.gone("Stop Page", "button")
        self.assertIsNone(surf.process.poll())
