"""Pages that speak, and push messages."""

import shutil
import time
import unittest

from surf import SurfTest, own_cef, until


@unittest.skipUnless(shutil.which("speech-dispatcher"), "needs Speech Dispatcher")
class SpeechTest(SurfTest):
    pages = {"/": "<title>Speech</title>"}

    def test_the_systems_voices(self):
        page = self.surf.go(self.web.url("/"))
        page.js("speechSynthesis.getVoices().length")
        until("voices", lambda: page.js("speechSynthesis.getVoices().length") > 0)


@own_cef
class PushTest(SurfTest):
    flags = "ignore-certificate-errors"
    pages = {
        "/": "<title>Push</title><button id=b>b</button><script>window.steps = [];"
        "b.onclick = async () => { try { steps.push(await Notification.requestPermission());"
        " const r = await navigator.serviceWorker.register('/sw.js'); await navigator.serviceWorker.ready;"
        " const k = await crypto.subtle.generateKey({name: 'ECDSA', namedCurve: 'P-256'}, true, ['sign', 'verify']);"
        " const raw = await crypto.subtle.exportKey('raw', k.publicKey); steps.push('subscribing');"
        " const s = await r.pushManager.subscribe({userVisibleOnly: true, applicationServerKey: raw});"
        " steps.push(s.endpoint); } catch (e) { steps.push(e.name); } }</script>",
        "/sw.js": ("text/javascript", "self.onpush = () => {}"),
    }

    def test_it_asks_the_push_service(self):
        """(No test gets to the internet: that it asks is all to see.)"""
        surf, asked = self.surf, lambda: [r for r in self.web.requests if "android.clients.google.com" in r[1]]
        page = surf.go(self.web.url("/"))
        time.sleep(1)
        self.assertFalse(asked())
        surf.press(page, "#b")
        surf.click("Allow", "button")
        until("subscribing", lambda: "subscribing" in page.js("steps"))
        until("the push service", asked, 30)
