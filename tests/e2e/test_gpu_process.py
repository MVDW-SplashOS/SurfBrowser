"""The GPU process ends while pages are open: they are drawn again."""

import os
import signal
import subprocess
import time
import unittest

from surf import Page, Surf, Web, own_cef, until

COUNTER = """<!doctype html><title>Counter</title><p id=n></p><script>
let n = 0;
(function frame() { document.getElementById("n").textContent = ++n; requestAnimationFrame(frame) })();
</script>"""


def gpu_process(surf):
    """Its process: the one child of the zygote without a sandbox (Chromium's
    GPU process is made from that and keeps its command line)."""
    rows = subprocess.run(["ps", "-eo", "pid=,ppid=,args="], capture_output=True, text=True, check=True).stdout
    table = {int(p): (int(parent), args) for p, parent, args in (r.split(None, 2) for r in rows.splitlines() if len(r.split(None, 2)) == 3)}

    def ours(pid):
        while pid in table and pid != surf.process.pid:
            pid = table[pid][0]
        return pid == surf.process.pid

    for pid, (parent, args) in table.items():
        zygote = "--no-zygote-sandbox" in args and "--no-zygote-sandbox" in table.get(parent, (0, ""))[1]
        if (zygote or "--type=gpu-process" in args) and ours(pid):
            return pid
    return None


@own_cef
class GpuProcessTest(unittest.TestCase):
    def test_pages_are_drawn_again(self):
        web = Web()
        self.addCleanup(web.close)
        web.pages["/counter"] = COUNTER
        surf = Surf(web=web)
        self.addCleanup(surf.cleanup)
        surf.start(web.url("/counter"))
        page = Page(until("the page", lambda: [t for t in surf.targets() if "/counter" in t["url"]])[0])
        self.addCleanup(page.close)

        def drawn():
            before = page.js("n")
            time.sleep(0.5)
            return page.js("n") > before + 3

        until("frames", drawn)
        for _ in range(2):
            old = until("the GPU process", lambda: gpu_process(surf))
            os.kill(old, signal.SIGKILL)
            until("another GPU process", lambda: gpu_process(surf) not in (None, old))
            until("frames after the GPU process ended", drawn)


if __name__ == "__main__":
    unittest.main()
