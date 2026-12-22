"""Who the user is, and who is asked where a site is: client certificates,
passkeys in sign-in fields, secure DNS."""

import base64
import http.server
import os
import shutil
import ssl
import struct
import subprocess
import threading
import time
import unittest
import urllib.parse

from surf import SurfTest, own_cef, until


def PASSKEY(name):
    return name.startswith("Use a Passkey…")


def serve(web, answer, clients=False):
    """An https server with the tests' certificate; `clients`: that asks for
    one as well."""

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            body = self.rfile.read(int(self.headers.get("content-length") or 0))
            kind, data = answer(self, body)
            self.send_response(200)
            self.send_header("content-type", kind)
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_POST = do_GET

        def log_message(self, *a):
            pass

    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(web.certificate, os.path.join(web.folder, "key.pem"))
    if clients:
        context.verify_mode = ssl.CERT_OPTIONAL
        context.load_verify_locations(os.path.join(web.folder, "ann.pem"))
        context.load_verify_locations(os.path.join(web.folder, "bob.pem"))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


@unittest.skipUnless(shutil.which("pk12util"), "needs pk12util and certutil (libnss3-tools)")
class ClientCertificateTest(SurfTest):
    pages = {"/": "<title>Start</title>"}
    flags = "ignore-certificate-errors"
    # (Chromium goes to this computer without the proxy)
    env = {"NO_PROXY": "localhost", "no_proxy": "localhost"}

    @classmethod
    def before(cls):
        web, run = cls.web, lambda *a: subprocess.run(a, check=True, capture_output=True)
        for name in ("ann", "bob"):
            file = os.path.join(web.folder, name)
            run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", file + ".key",
                "-out", file + ".pem", "-days", "2", "-subj", f"/CN={name}/O=Surf",
                "-addext", "extendedKeyUsage=clientAuth",
                "-addext", "basicConstraints=critical,CA:FALSE")  # fmt: skip
            run("openssl", "pkcs12", "-export", "-inkey", file + ".key", "-in", file + ".pem", "-name", name,
                "-out", file + ".p12", "-passout", "pass:x")  # fmt: skip
        # both places Chromium looks in
        for folder in (cls.surf.path(".pki/nssdb"), cls.surf.path("data/pki/nssdb")):
            os.makedirs(folder)
            run("certutil", "-d", f"sql:{folder}", "-N", "--empty-password")
            for name in ("ann", "bob"):
                run("pk12util", "-d", f"sql:{folder}", "-i", os.path.join(web.folder, name + ".p12"), "-W", "x", "-K", "")

        def who(request, _):
            cert = request.connection.getpeercert() or {}
            names = [v for part in cert.get("subject", ()) for k, v in part if k == "commonName"]
            return "text/html", f"<title>Hello {names[0] if names else 'nobody'}</title>".encode()

        cls.servers = [serve(web, who, clients=True) for _ in range(2)]

    def test_choosing(self):
        surf = self.surf
        with self.subTest("one"):
            surf.enter(f"https://localhost:{self.servers[0].server_address[1]}/")
            surf.find("Identify Yourself with a Certificate?")
            surf.containing("Serial number")
            surf.point(surf.find("bob", "list item"))
            surf.click("Use Certificate", "button")
            until("the name", lambda: any("Hello bob" == t["title"] for t in surf.targets()))
        with self.subTest("none"):
            surf.enter(f"https://localhost:{self.servers[1].server_address[1]}/")
            surf.find("Identify Yourself with a Certificate?")
            surf.click("Continue Without", "button")
            until("no name", lambda: any("Hello nobody" == t["title"] for t in surf.targets()))


@own_cef
class PasskeyFieldTest(SurfTest):
    pages = {
        "/": "<title>Sign In</title><form><input id=user autocomplete='username webauthn'></form><script>"
        "window.result = 'none'; window.stop = new AbortController();"
        "navigator.credentials.get({mediation: 'conditional', signal: stop.signal,"
        " publicKey: {challenge: new Uint8Array(32)}}).then(() => result = 'yes', e => result = e.name)</script>"
    }

    def test_from_another_device(self):
        surf = self.surf
        page = surf.go(self.web.url("/"))
        self.assertTrue(page.js("PublicKeyCredential.isConditionalMediationAvailable()"))
        surf.press(page, "#user")
        surf.click(PASSKEY, "button")
        until("its dialog", lambda: [d for d in surf.all(role="dialog") if d.showing])
        time.sleep(1)
        surf.keys("Esc")
        until("the dialog gone", lambda: not [d for d in surf.all(role="dialog") if d.showing])
        # not with the page's request gone
        page = surf.go(self.web.url("/"))
        page.js("stop.abort()")
        until("the end", lambda: page.js("result") == "AbortError")
        surf.press(page, "#user")
        time.sleep(1)
        self.assertFalse(surf.all(PASSKEY, "button"))


class SecureDnsTest(SurfTest):
    flags = "ignore-certificate-errors"
    # (a proxy would look the sites up)
    env = {"NO_PROXY": "dns.example,localhost", "no_proxy": "dns.example,localhost"}
    pages = {"/": "<title>Start</title>", "/found": "<title>Found</title>"}

    @classmethod
    def before(cls):
        cls.asked = []

        def answer(request, body):
            if not body:
                text = urllib.parse.parse_qs(urllib.parse.urlsplit(request.path).query)["dns"][0]
                body = base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
            at, name = 12, []
            while body[at]:
                name.append(body[at + 1 : at + 1 + body[at]].decode())
                at += 1 + body[at]
            question, kind = body[12 : at + 5], struct.unpack(">H", body[at + 1 : at + 3])[0]
            cls.asked.append(".".join(name))
            found = kind == 1
            reply = body[:2] + struct.pack(">HHHHH", 0x8180, 1, int(found), 0, 0) + question
            if found:
                reply += struct.pack(">HHHIH4B", 0xC00C, 1, 1, 60, 4, 127, 0, 0, 1)
            return "application/dns-message", reply

        cls.server = serve(cls.web, answer)
        address = f"https://localhost:{cls.server.server_address[1]}/dns-query"
        cls.surf.settings.update({"secure-dns": "custom", "secure-dns-server": address, "https-first": False})

    def test_another_server(self):
        surf = self.surf
        self.web.pages[f"http://dns.example:{self.web.port}/found"] = self.pages["/found"]
        surf.enter(f"http://dns.example:{self.web.port}/found")
        until("the page", lambda: any(t["title"] == "Found" for t in surf.targets()))
        self.assertIn("dns.example", self.asked)
        # off again: nobody knows the site
        surf.set(**{"secure-dns": "off"})
        time.sleep(1)
        self.asked.clear()
        surf.enter(f"http://other.dns.example:{self.web.port}/found")
        time.sleep(3)
        self.assertEqual(self.asked, [])
