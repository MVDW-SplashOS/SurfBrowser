"""What a crash leaves for SplashReport, and the question whether to send it."""

import os
import signal
import subprocess

from surf import Surf, SurfTest, binary


class LeftByACrashTest(SurfTest):
    pages = {"/": "<title>Shop</title>Shop"}

    def crash(self, number):
        surf = self.surf
        left = surf.path("left")
        surf.extra = {**surf.extra, "SPLASH_REPORT_FILE": left}
        if surf.process:
            surf.end()
        surf.start()
        surf.go(self.web.url("/"))
        os.kill(surf.process.pid, number)
        self.assertEqual(surf.process.wait(30), -number)
        surf.process = None
        text = open(left).read()
        self.assertRegex(text, r"^session: .*GTK 4\.")
        self.assertRegex(text, r"\n/\S+\(.*\+0x[0-9a-f]+\)")
        self.assertNotIn("localhost", text)

    def test_what_is_left(self):
        for number in (signal.SIGSEGV, signal.SIGABRT):
            with self.subTest(number):
                self.crash(number)


class CrashQuestionTest(SurfTest):
    def ask(self, answer, file=None):
        surf = Surf()
        self.addCleanup(surf.cleanup)
        file = file or surf.path("report")
        with open(surf.path("report"), "w") as f:
            f.write("Surf crashed (SIGSEGV) in libcef.so\n\na trace\n")
        if answer is None:
            os.makedirs(surf.path("state"), exist_ok=True)
            return subprocess.run([binary(), f"--crash-report={file}"], env=surf.environment(), timeout=20).returncode
        surf.start(f"--crash-report={file}", pages=False)
        surf.containing("diagnostics.splashos.com")
        surf.find("The report")
        if answer == "Esc":
            surf.keys("Esc")
        else:
            surf.click(answer, "button")
        code = surf.process.wait(20)
        surf.process = None
        return code

    def test_sent_only_when_told_to(self):
        self.assertEqual(self.ask("Send Report"), 0)
        self.assertEqual(self.ask("Don’t Send"), 1)
        self.assertEqual(self.ask("Esc"), 1)

    def test_nothing_to_show(self):
        self.assertEqual(self.ask(None, "/nonexistent/report"), 1)
