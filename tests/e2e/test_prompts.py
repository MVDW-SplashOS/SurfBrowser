"""Dialogs of devices and passkeys, a page's shields, dropped files."""

import json
import os
import subprocess
import time

from gi.repository import GLib
from surf import SurfTest, own_cef, until

BUTTON = "<title>Ask</title><script>window.result = 'none'; const did = p => p.then(() => result = 'yes', e => result = e.name)</script>"
ASKS = {
    "usb": "navigator.usb.requestDevice({filters: []})",
    "hid": "navigator.hid.requestDevice({filters: []})",
    "serial": "navigator.serial.requestPort()",
    "passkey": "navigator.credentials.get({publicKey: {challenge: new Uint8Array(32), timeout: 60000}})",
    "new": "navigator.credentials.create({publicKey: {challenge: new Uint8Array(32), rp: {name: 'x'},"
    " user: {id: new Uint8Array(8), name: 'ann', displayName: 'Ann'}, pubKeyCredParams: [{type: 'public-key', alg: -7}]}})",
    "fonts": "window.queryLocalFonts()",
    "screen": "navigator.mediaDevices.getDisplayMedia({video: true})",
    "camera": "navigator.mediaDevices.getUserMedia({video: true, audio: true})",
    "directory": "window.showDirectoryPicker()",
    "windows": "window.getScreenDetails()",
}
PAGES = {
    "/": BUTTON + "".join(f'<button id={k} onclick="did({v})">{k}</button>' for k, v in ASKS.items())
    + "<textarea id=drop rows=9></textarea>"
}  # fmt: skip


@own_cef
class DevicesTest(SurfTest):
    pages = PAGES

    def press(self, name):
        page = self.surf.go(self.web.url("/"))
        self.surf.press(page, "#" + name)
        return page

    def cancelled(self, page):
        until("the answer", lambda: page.js("result") != "none")

    def test_choosers(self):
        surf = self.surf
        for name in ("usb", "hid", "serial"):
            with self.subTest(name):
                page = self.press(name)
                surf.click("Cancel", "button")
                self.cancelled(page)

    def test_passkeys(self):
        surf = self.surf
        for name in ("passkey", "new"):
            with self.subTest(name):
                page = self.press(name)
                until("its dialog", lambda: [d for d in surf.all(role="dialog") if d.showing])
                time.sleep(1)
                rows = [r for r in surf.all(role="list item") if r.showing and r.name]
                if rows:
                    surf.point(rows[0])
                    time.sleep(1)
                surf.keys("Esc")
                self.cancelled(page)

    def test_permissions(self):
        for name in ("fonts", "windows"):
            with self.subTest(name):
                page = self.press(name)
                self.surf.click("Allow", "button")
                self.cancelled(page)


class ShieldsTest(SurfTest):
    pages = PAGES

    def test_report_and_switches(self):
        surf = self.surf
        surf.go(self.web.url("/", host="127.0.0.1"))
        surf.click(lambda n: n.startswith("Site Settings"), "toggle button")
        time.sleep(0.5)
        surf.click("Report a Broken Site…", "button")
        surf.find("Report a Broken Site")
        surf.fields("What Doesn’t Work?")[-1].write("all of it")
        surf.click("Open Report", "button")
        until("the form", lambda: "github.com" in surf.tabs())


class OldSettingsTest(SurfTest):
    """GPU frames that never come: Surf goes on with CPU frames."""

    pages = PAGES
    env = {"SURF_FRAMES": "dmabuf", "SURF_TEST_NO_FRAMES": "1", "SURF_OZONE": "x11"}

    def test_it_still_works(self):
        self.surf.go(self.web.url("/"))
        time.sleep(4)
        self.assertIsNone(self.surf.process.poll())


class KeyringTest(SurfTest):
    """Passwords in a real Secret Service (of the tests' own bus)."""

    pages = PAGES
    env = {"SURF_KEYRING": None}

    @classmethod
    def before(cls):

        home = cls.surf.path("")
        cls.keyring = subprocess.Popen(
            ["gnome-keyring-daemon", "--foreground", "--unlock", "--components=secrets"],
            stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env=dict(os.environ, HOME=home, XDG_DATA_HOME=home + "/keyrings"),
        )  # fmt: skip
        cls.addClassCleanup(cls.keyring.wait)
        cls.addClassCleanup(cls.keyring.terminate)
        cls.keyring.stdin.write(b"test")
        cls.keyring.stdin.close()
        time.sleep(1)

    def test_passwords_are_kept_in_it(self):
        surf = self.surf
        file = surf.path("passwords.csv")
        with open(file, "w") as f:
            f.write("name,url,username,password\na,https://a.example/,ann,Long-Secret-77\n")
        surf.do("win.passwords")
        surf.do("passwords.import", surf.dialog("Passwords"))
        surf.choose_file(file)
        surf.containing("a.example")
        surf.close("Passwords")
        surf.do("win.forms")
        surf.click("Add a Card", "button")
        surf.fields("Card Number")[-1].write("4111 1111 1111 1111")
        surf.fields("Name on the Card")[-1].write("Ann Smith")
        surf.fields("Expires (MM/YY)")[-1].write("12/39")
        surf.click("Save", "button")
        surf.containing("1111")
        surf.restart()
        surf.do("win.forms")
        surf.containing("1111")
        surf.close("Addresses and Cards")
        surf.do("win.passwords")
        surf.containing("a.example")
        self.assertFalse([w for w in surf.all(lambda n: n.startswith("No keyring"), "label") if w.showing])
        found = [os.path.join(d, f) for d, _, fs in os.walk(surf.data) for f in fs if "assword" in f]
        self.assertFalse([f for f in found if b"Long-Secret-77" in open(f, "rb").read()])


def pin(**more):
    return {"min": 4, "attempts": 2, "error": None, **more}


class HardwareTest(SurfTest):
    """TVs, security keys and Bluetooth devices this computer does not have:
    the messages Chromium would send about them."""

    pages = PAGES
    env = {"SURF_TEST_MESSAGES": "1"}

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.surf.go(cls.web.url("/"))

    def tell(self, **message):
        text = GLib.Variant("s", json.dumps(message))
        for browser in range(1, 5):  # (whichever the tab is)
            text = GLib.Variant("s", json.dumps({"browser": browser, **message}))
            self.surf.app_do("test-message", text)
        time.sleep(0.4)

    def test_cast(self):
        surf = self.surf
        tv = {"id": "tv", "name": "The TV", "state": "available", "audio": False}
        speaker = {"id": "sp", "name": "Speaker", "state": "connected", "audio": True, "route": "r", "playing": "A song"}
        self.tell(type="cast_devices", devices=[])
        self.tell(type="cast_devices", devices=[tv, speaker, dict(tv, id="x", name="Broken", state="", issue="No answer")])
        surf.find("The TV")
        surf.containing("A song")
        surf.containing("No answer")
        surf.point(surf.find("The TV", "list item"))
        self.tell(type="cast_devices", devices=[dict(tv, state="connecting"), dict(speaker, state="disconnecting")])
        self.tell(type="cast_gone")
        surf.gone("The TV")

    @own_cef
    def test_casting_the_tab(self):
        surf = self.surf
        surf.go(self.web.url("/"))
        surf.do("win.cast")
        surf.find("Looking for devices…")
        surf.keys("Esc")
        surf.gone("Looking for devices…")
        tv = {"id": "tv", "name": "The TV", "state": "available", "audio": False, "modes": ["tab", "screen"]}
        speaker = dict(tv, id="sp", name="Speaker", audio=True, modes=["tab"])
        self.tell(type="cast_devices", devices=[tv, speaker])
        surf.find("This Tab")
        self.assertTrue(surf.find("Speaker", "list item").enabled)
        surf.point(surf.find("Show"))
        time.sleep(0.5)
        surf.keys("Down")
        surf.keys("Enter")
        surf.find("The Whole Screen")
        until("no screen for the speaker", lambda: not surf.find("Speaker", "list item").enabled)
        surf.keys("Esc")
        surf.gone("The TV")

    @own_cef
    def test_an_extension_that_records(self):
        surf = self.surf
        self.surf.app_do("test-message", GLib.Variant("s", json.dumps(
            {"type": "choose_desktop", "request": 99, "name": "Recorder", "screen": True, "tabs": True})))  # fmt: skip
        surf.containing("Share with")
        surf.click("Share", "button")
        surf.gone("Share with “Recorder”?")

    def test_bluetooth(self):
        surf = self.surf
        ask = {"type": "device_chooser", "chooser": 7, "title": "x wants to pair", "ok": "Pair", "none": "Nothing found"}
        device = {"name": "Heart Rate", "paired": False, "connected": False, "signal": 3}
        self.tell(**ask, adapter_off=True)
        self.tell(**ask, unauthorized=True)
        self.tell(**ask, rescan=True, refreshing=True, options=[])
        self.tell(**ask, rescan=True, options=[device, dict(device, name="Watch", paired=True, connected=True, signal=0)])
        surf.find("Heart Rate")
        surf.click("Search Again", "button")
        surf.point(surf.find("Heart Rate", "list item"))
        surf.gone("Heart Rate")
        self.tell(**ask, multiple=True, options=[device, dict(device, name="Watch")])
        surf.find("Watch")
        self.tell(type="device_chooser_gone", chooser=7)
        surf.gone("Heart Rate")

    def test_passkeys(self):
        surf = self.surf
        names = [("This Computer", "this-device"), ("Phone", "phone"), ("Key", "usb"), ("Ann", "passkey"), ("P", "password"), ("O", "other")]
        choices = [{"name": n, "description": "About it", "kind": k} for n, k in names]
        base = {"type": "webauthn", "site": "example.com", "can_retry": True}
        accounts = [{"name": "ann", "display_name": "Ann"}, {"name": "bob", "display_name": "", "provider": "Keeper"}]
        self.tell(**base, step="MechanismSelection", mechanisms=choices)
        surf.find("This Computer")
        self.tell(**base, step="SelectPriorityMechanism", mechanisms=choices, priority=0)
        for step in (
            "UsbInsertAndActivate", "CableV2QRCode", "CableActivate", "CableV2Connecting", "CableV2Connected", "CableV2Error",
            "BlePowerOnManual", "BlePowerOnAutomatic", "BlePermissionMac", "OffTheRecordInterstitial", "TimedOut",
            "NoAvailableTransports", "KeyNotRegistered", "KeyAlreadyRegistered", "MissingCapability", "StorageFull",
            "ClientPinErrorSoftBlock", "ClientPinErrorHardBlock", "ClientPinErrorAuthenticatorRemoved",
            "InlineBioEnrollment", "RetryInternalUserVerification", "ResidentCredentialConfirmation",
            "EnterpriseAttestationPermissionRequest", "ErrorNoPasskeys", "ErrorInternalUnrecognized", "SomethingNew",
        ):  # fmt: skip
            self.tell(**base, step=step, create=step.startswith("C"), qr="FIDO:/1234567890" if "QR" in step else "")
            self.assertTrue([d for d in surf.all(role="dialog") if d.showing], step)
        self.tell(**base, step="SelectAccount", accounts=accounts)
        surf.find("Ann")
        for error in ("wrong", "short", "same", "invalid", "locked"):
            self.tell(**base, step="ClientPinEntry", pin=pin(error=error))
        self.tell(**base, step="ClientPinEntry", pin=pin())
        surf.secret("PIN", "1234")
        surf.click("Continue", "button")
        self.tell(**base, step="ClientPinSetup", create=True, pin=pin())
        surf.secret("New PIN", "1234")
        surf.secret("Repeat the PIN", "9999")
        self.assertFalse(surf.find("Continue", "button").enabled)
        surf.secret("Repeat the PIN", "1234")
        surf.click("Continue", "button")
        self.tell(type="webauthn_gone")
        until("no dialog", lambda: not [d for d in surf.all(role="dialog") if d.showing])
