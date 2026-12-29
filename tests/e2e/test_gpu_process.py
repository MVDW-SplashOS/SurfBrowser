"""The GPU process ends while pages are open: they are drawn again."""

import contextlib
import os
import signal
import subprocess
import time

from surf import SurfTest, own_cef, until

COUNTER = """<!doctype html><title>Counter</title><p id=n></p><script>
let n = 0;
(function frame() { document.getElementById("n").textContent = ++n; requestAnimationFrame(frame) })();
</script>"""


def children(surf):
    """Its processes and theirs: (pid, command line)."""
    rows = subprocess.run(["ps", "-eo", "pid=,ppid=,args="], capture_output=True, text=True, check=True).stdout
    table = {int(p): (int(parent), args) for p, parent, args in (r.split(None, 2) for r in rows.splitlines() if len(r.split(None, 2)) == 3)}

    def ours(pid):
        while pid in table and pid != surf.process.pid:
            pid = table[pid][0]
        return pid == surf.process.pid

    return [(pid, args) for pid, (_, args) in table.items() if pid != surf.process.pid and ours(pid)]


def gpu_process(surf):
    """Its process: the one child of the zygote without a sandbox (Chromium's
    GPU process is made from that and keeps its command line)."""
    ours = dict(children(surf))
    for pid, args in ours.items():
        with contextlib.suppress(OSError):
            with open(f"/proc/{pid}/stat") as f:
                parent = int(f.read().rsplit(")", 1)[1].split()[1])
            zygote = "--no-zygote-sandbox" in args and "--no-zygote-sandbox" in ours.get(parent, "")
            if zygote or "--type=gpu-process" in args:
                return pid
    return None


@own_cef
class GpuProcessTest(SurfTest):
    pages = {"/counter": COUNTER}

    def test_pages_are_drawn_again(self):
        surf = self.surf
        page = surf.go(self.web.url("/counter"))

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
