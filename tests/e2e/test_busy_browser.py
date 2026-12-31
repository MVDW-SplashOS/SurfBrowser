"""Pages that give the browser process a lot to do."""

import time

from surf import SurfTest, until


class BusyBrowserTest(SurfTest):
    pages = {"/": "<title>First</title>", "/two": "<title>Two</title>"}

    @classmethod
    def before(cls):
        # (messages between sites go through the browser process)
        cls.web.pages.update({
            "/flood": f"<title>Flood</title><iframe src='http://127.0.0.1:{cls.web.port}/source'></iframe>",
            "/source": "<script>setInterval(() => { for (let i = 0; i < 2000; i++) parent.postMessage(1, '*') }, 5)</script>",
        })  # fmt: skip

    def main_thread(self):
        """The processor time of Surf's main thread, in seconds."""
        pid = self.surf.process.pid
        with open(f"/proc/{pid}/task/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / 100

    def test_work_that_is_left_is_done_at_once(self):
        """CEF's work calls stop after 10 ms. What was left waited for the
        next heartbeat, so the main thread never had more than a third of a
        core, and with more to do than that pages did not load for minutes."""
        self.surf.go(self.web.url("/"))
        self.surf.enter(self.web.url("/flood"))
        until("the busy page", lambda: self.surf.tabs() == ["Flood"])

        def share():
            before, start = self.main_thread(), time.time()
            time.sleep(2)
            return (self.main_thread() - before) / (time.time() - start)

        until("the main thread to use more than its heartbeat", lambda: share() > 0.45, 30)
