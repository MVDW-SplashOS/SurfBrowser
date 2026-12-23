"""The engine without Surf, as other apps use it (crates/surf-engine/examples/
embedder.rs checks itself)."""

import os
import subprocess
import unittest

from surf import Surf, Web, binary


class EmbedderTest(unittest.TestCase):
    wayland = False

    def test_it(self):
        web = Web()
        self.addCleanup(web.close)
        web.pages.update({"/": "<title>One</title>one", "/two": "<title>Two</title>two"})
        surf = Surf(web=web)  # (for its folders and environment)
        self.addCleanup(surf.cleanup)
        surf.port = 0
        os.makedirs(surf.path("data"))
        program = os.path.join(os.path.dirname(binary()), "embedder")
        p = subprocess.run(
            [program, web.url("/").rstrip("/"), surf.home], env=surf.environment(), cwd=surf.home,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", timeout=150,
        )  # fmt: skip
        print(p.stdout)
        self.assertEqual(p.returncode, 0)
        self.assertIn("all done", p.stdout)
        self.assertNotIn("CRITICAL", p.stdout)
