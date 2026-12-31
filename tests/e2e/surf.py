"""Drives a real Surf for the end-to-end tests: its own profile, X server and
session bus, its widgets by accessible name (AT-SPI), its pages over the
DevTools protocol, and a web server for them to load. Only the standard
library and GObject introspection; run.py sets up the display and the bus."""

import base64
import ctypes
import hashlib
import http.server
import json
import os
import re
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import tempfile
import threading
import time
import unittest
import urllib.parse
import urllib.request
import zipfile

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib  # noqa: E402

ROOT = os.path.realpath(os.path.join(os.path.dirname(__file__), "../.."))
WAIT = float(os.environ.get("SURF_E2E_WAIT", "15"))


def until(what, f, wait=WAIT):
    """What `f` returns once it is true; fails naming `what` if it never is."""
    end, error = time.time() + wait, None
    while True:
        try:
            value = f()
            if value:
                return value
            error = None
        except (GLib.Error, OSError, KeyError, IndexError, TypeError, PageError) as e:
            error = e
        if time.time() > end:
            raise AssertionError(f"waited {wait:.0f} s for {what}" + (f" ({error!r})" if error else ""))
        time.sleep(0.05)


# for tests of what only Surf's own CEF can do (run.py --cef)
own_cef = unittest.skipUnless(os.environ.get("SURF_E2E_OWN_CEF"), "needs Surf's own CEF (run.py --cef)")


class PageError(Exception):
    pass


# ---- the web ----


class Web:
    """A web server on two origins (localhost and 127.0.0.1), and the proxy
    Surf reaches every other site through: no test gets to the internet.
    `pages` maps a path, or `https://site/path`, to HTML, to a type and
    bytes, to a status with headers and one of those, or to a function of
    the request giving one."""

    # sites Surf itself fetches from over https (their certificate names)
    SITES = (
        "api.github.com", "github.com", "api.pwnedpasswords.com", "clients2.google.com", "ublockorigin.github.io",
        "raw.githubusercontent.com", "easylist.to", "malware-filter.gitlab.io", "curbengh.github.io", "gitlab.com",
        "chromewebstore.google.com", "accounts.google.com", "www.youtube.com", "firefox.settings.services.mozilla.com", "firefox-settings-attachments.cdn.mozilla.net", "secure.example", "search.brave.com", "gitflic.ru",
    )  # fmt: skip

    def __init__(self):
        self.pages, self.requests = {}, []
        self.folder = tempfile.mkdtemp(prefix="surf-web-")
        self.certificate = os.path.join(self.folder, "cert.pem")
        key = os.path.join(self.folder, "key.pem")
        names = ",".join(f"DNS:{n}" for n in (*self.SITES, "localhost"))
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", self.certificate,
             "-days", "2", "-subj", "/CN=Surf tests/O=Surf", "-addext", f"subjectAltName={names}",
             "-addext", "basicConstraints=critical,CA:FALSE"],
            check=True, capture_output=True,
        )  # fmt: skip
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(self.certificate, key)
        web = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def answer(self):
                length = int(self.headers.get("content-length") or 0)
                self.body = self.rfile.read(length)
                url = urllib.parse.urlsplit(self.path)
                secure = isinstance(self.connection, ssl.SSLSocket)
                site = f"https://{self.headers.get('host')}" if secure else f"{url.scheme}://{url.netloc}"
                web.requests.append((self.command, (site if secure else "") + self.path))
                page = web.pages.get(site + url.path, None if secure else web.pages.get(url.path))
                if callable(page):
                    page = page(self)
                status, headers = 200, {}
                if page is None:
                    status, page = 404, "<title>Not Found</title>"
                if isinstance(page, tuple) and isinstance(page[0], int):
                    status, headers, page = page
                kind = "text/html; charset=utf-8"
                if isinstance(page, tuple):
                    kind, page = page
                # (bytes in parts: each a second after the one before)
                parts = page if isinstance(page, list) else [page.encode() if isinstance(page, str) else page]
                data = b"".join(parts)
                self.send_response(status)
                for k, v in {"content-type": kind, "content-length": str(len(data)), **headers}.items():
                    self.send_header(k, v)
                self.end_headers()
                if self.command != "HEAD":
                    for i, part in enumerate(parts):
                        time.sleep(1 if i else 0)
                        self.wfile.write(part)

            do_GET = do_POST = do_HEAD = answer

            def do_CONNECT(self):
                """A proxy's tunnel: the site at its end is us as well."""
                self.send_response(200)
                self.end_headers()
                try:
                    self.connection = context.wrap_socket(self.connection, server_side=True)
                except OSError:  # (it does not trust us)
                    self.close_connection = True
                    return
                self.rfile = self.connection.makefile("rb", -1)
                self.wfile = self.connection.makefile("wb", 0)
                self.close_connection = False

            def log_message(self, *a):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def url(self, path="/", host="localhost"):
        return f"http://{host}:{self.port}{path}"

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        shutil.rmtree(self.folder, ignore_errors=True)


# ---- DevTools ----


class Page:
    """One page over the DevTools protocol."""

    def __init__(self, info):
        self.info, self.next = info, 0
        url = urllib.parse.urlsplit(info["webSocketDebuggerUrl"])
        self.sock = socket.create_connection((url.hostname, url.port), timeout=WAIT)
        key = base64.b64encode(os.urandom(16)).decode()
        self.sock.sendall(
            f"GET {url.path} HTTP/1.1\r\nHost: {url.netloc}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
        )
        self.stream = self.sock.makefile("rb")
        if b"101" not in self.stream.readline():
            raise PageError("no websocket")
        while self.stream.readline().strip():
            pass

    def _receive(self):
        text = b""
        while True:
            a, b = self.stream.read(2)
            n = b & 127
            if n == 126:
                n = struct.unpack(">H", self.stream.read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self.stream.read(8))[0]
            data = self.stream.read(n)
            if a & 15 == 8:
                raise PageError("the page went away")
            if a & 15 in (0, 1):
                text += data
                if a & 128:
                    return json.loads(text)

    def call(self, method, **params):
        self.next += 1
        data = json.dumps({"id": self.next, "method": method, "params": params}).encode()
        mask = os.urandom(4)
        size = bytes([128 | len(data)]) if len(data) < 126 else b"\xfe" + struct.pack(">H", len(data))
        if len(data) > 65535:
            size = b"\xff" + struct.pack(">Q", len(data))
        self.sock.sendall(b"\x81" + size + mask + bytes(c ^ mask[i % 4] for i, c in enumerate(data)))
        while True:
            m = self._receive()
            if m.get("id") == self.next:
                if "error" in m:
                    raise PageError(m["error"]["message"])
                return m["result"]

    def js(self, expression, gesture=False):
        end = time.time() + WAIT
        while True:
            try:
                r = self.call(
                    "Runtime.evaluate", expression=expression, returnByValue=True, awaitPromise=True, userGesture=gesture
                )
                break
            except PageError as e:  # (between two documents: nothing has run)
                if "Cannot find default execution context" not in str(e) or time.time() > end:
                    raise
                time.sleep(0.05)
        if "exceptionDetails" in r:
            raise PageError(r["exceptionDetails"].get("exception", {}).get("description", "threw"))
        return r["result"].get("value")

    def close(self):
        self.stream.close()
        self.sock.close()


# ---- widgets ----

S = Atspi.StateType


class Widget:
    def __init__(self, node):
        self.node = node

    @property
    def name(self):
        return self.node.get_name() or ""

    @property
    def role(self):
        return self.node.get_role_name()

    @property
    def text(self):
        return Atspi.Text.get_text(self.node, 0, -1)

    def has(self, state):
        return self.node.get_state_set().contains(state)

    @property
    def showing(self):
        return self.has(S.SHOWING)

    @property
    def checked(self):
        return self.has(S.CHECKED) or self.has(S.PRESSED)

    @property
    def enabled(self):
        return self.has(S.SENSITIVE)

    @property
    def parent(self):
        return Widget(self.node.get_parent())

    def children(self):
        for i in range(self.node.get_child_count()):
            child = self.node.get_child_at_index(i)
            if child is not None:
                yield Widget(child)

    def tree(self):
        yield self
        for child in self.children():
            yield from child.tree()

    def all(self, name=None, role=None, showing=True):
        """The widgets under this one with that name (or whose name `name`
        says yes to) and role."""
        found = []
        # (what a switch is to the accessibility bus depends on libadwaita)
        roles = ("check box", "switch") if role == "check box" else (role,)

        def look(w):
            try:
                if showing and not w.showing and w.role not in ("application", "frame", "window"):
                    return
                fits = name is None or (name(w.name) if callable(name) else w.name == name)
                if fits and (role is None or w.role in roles):
                    found.append(w)
                kids = list(w.children())
            except (GLib.Error, RuntimeError):
                return  # it went away meanwhile
            for k in kids:
                look(k)

        look(self)
        return found

    def actions(self):
        try:
            return [Atspi.Action.get_action_name(self.node, i) for i in range(Atspi.Action.get_n_actions(self.node))]
        except GLib.Error:  # (what is in a page may have none)
            return []

    def act(self, name):
        actions = self.actions()
        if name not in actions:
            raise AssertionError(f"{self} has no action {name}: {actions}")
        Atspi.Action.do_action(self.node, actions.index(name))

    def click(self):
        """Presses the widget: its own action, or the button inside it."""
        for w in self.tree():
            for a in ("click", "toggle", "press", "activate"):
                if a in w.actions():
                    return w.act(a)
        raise AssertionError(f"{self} cannot be clicked")

    def place(self):
        """Its x, y, width and height, in its window."""
        return Atspi.Component.get_extents(self.node, Atspi.CoordType.WINDOW)

    def spot(self):
        """Its middle, in its window."""
        e = self.place()
        return e.x + e.width / 2, e.y + e.height / 2

    def write(self, text):
        for w in self.tree():
            if w.has(S.EDITABLE):
                Atspi.EditableText.set_text_contents(w.node, text)
                return w
        raise AssertionError(f"{self} is not a text field")

    def dump(self, depth=0):
        # (unnamed boxes only say how deep things are)
        lines = [f"{'  ' * depth}{self}"] if self.name and self.showing else []
        for c in self.children():
            lines += c.dump(depth + bool(lines))
        return lines

    def __repr__(self):
        return f"{self.role} {self.name!r}{'' if self.showing else ' (hidden)'}"


# ---- the keyboard and mouse (XTEST) ----


class Input:
    KEYS = {"Ctrl": "Control_L", "Shift": "Shift_L", "Alt": "Alt_L", "Enter": "Return", "Esc": "Escape"}

    def __init__(self):
        self.x = ctypes.CDLL("libX11.so.6")
        self.t = ctypes.CDLL("libXtst.so.6")
        self.x.XOpenDisplay.restype = ctypes.c_void_p
        self.x.XStringToKeysym.restype = ctypes.c_ulong
        self.x.XDefaultRootWindow.restype = ctypes.c_ulong
        self.d = ctypes.c_void_p(self.x.XOpenDisplay(None))
        self.root = ctypes.c_ulong(self.x.XDefaultRootWindow(self.d))
        # (a window can go between listing and asking: Xlib would exit)
        self.on_error = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p)(lambda d, e: 0)
        self.x.XSetErrorHandler(self.on_error)

    def windows(self):
        """The visible top-level windows' ids, the top one last."""
        root, parent, kids, n = ctypes.c_ulong(), ctypes.c_ulong(), ctypes.POINTER(ctypes.c_ulong)(), ctypes.c_uint()
        self.x.XQueryTree(self.d, self.root, *(ctypes.byref(v) for v in (root, parent, kids, n)))
        found = [kids[i] for i in range(n.value)]
        self.x.XFree(kids)
        return [w for w in found if (g := self.geometry(w)) and g[2] > 50]

    def geometry(self, window):
        class Attributes(ctypes.Structure):
            _fields_ = [(n, ctypes.c_int) for n in ("x", "y", "w", "h", "border", "depth")] + [
                ("visual", ctypes.c_void_p), ("root", ctypes.c_ulong), ("cls", ctypes.c_int),
                ("bits", ctypes.c_int), ("win", ctypes.c_int), ("store", ctypes.c_int),
                ("planes", ctypes.c_ulong), ("pixel", ctypes.c_ulong), ("save", ctypes.c_int),
                ("colormap", ctypes.c_ulong), ("installed", ctypes.c_int), ("state", ctypes.c_int),
                ("masks", ctypes.c_long * 3), ("popup", ctypes.c_int), ("rest", ctypes.c_byte * 64),
            ]  # fmt: skip

        a = Attributes()
        self.x.XGetWindowAttributes(self.d, ctypes.c_ulong(window), ctypes.byref(a))
        # (GTK's popovers are windows too, and get the keyboard from theirs)
        return (a.x, a.y, a.w, a.h) if a.state == 2 and not a.popup else None

    def place(self, window, x, y, w, h):
        self.x.XMoveResizeWindow(self.d, ctypes.c_ulong(window), x, y, w, h)
        self.x.XSync(self.d, 0)

    def focus(self):
        """There is no window manager: the top window gets the keyboard."""
        windows = self.windows()
        if windows:
            self.x.XSetInputFocus(self.d, ctypes.c_ulong(windows[-1]), 1, 0)
            self.x.XSync(self.d, 0)
            time.sleep(0.05)

    def _key(self, name, down):
        sym = self.x.XStringToKeysym(self.KEYS.get(name, name).encode())
        code = self.x.XKeysymToKeycode(self.d, ctypes.c_ulong(sym))
        if not code:
            raise AssertionError(f"no key {name}")
        self.t.XTestFakeKeyEvent(self.d, code, down, 0)
        self.x.XSync(self.d, 0)

    def keys(self, combo):
        """`Ctrl+Shift+t`"""
        self.focus()
        names = combo.split("+")
        for n in names:
            self._key(n, 1)
        for n in reversed(names):
            self._key(n, 0)
        time.sleep(0.05)

    def type(self, text):
        self.focus()
        names = {" ": "space", ".": "period", "/": "slash", "-": "minus", ",": "comma"}
        for c in text:
            shift = c.isupper()
            if shift:
                self._key("Shift", 1)
            self._key(names.get(c, c), 1)
            self._key(names.get(c, c), 0)
            if shift:
                self._key("Shift", 0)
            time.sleep(0.01)

    def move(self, x, y):
        self.t.XTestFakeMotionEvent(self.d, -1, int(x), int(y), 0)
        self.x.XSync(self.d, 0)
        time.sleep(0.03)

    def button(self, button, down):
        self.t.XTestFakeButtonEvent(self.d, button, down, 0)
        self.x.XSync(self.d, 0)
        time.sleep(0.03)

    def click(self, x, y, button=1, times=1):
        self.move(x, y)
        for _ in range(times):
            self.button(button, 1)
            self.button(button, 0)

    def drag(self, x0, y0, x1, y1, steps=12):
        self.move(x0, y0)
        self.button(1, 1)
        for i in range(1, steps + 1):
            self.move(x0 + (x1 - x0) * i / steps, y0 + (y1 - y0) * i / steps)
        self.button(1, 0)


# ---- the browser ----


def binary():
    return os.environ.get("SURF_E2E_BINARY") or os.path.join(ROOT, "target/debug/surf-browser")


class Surf:
    """A running Surf with a profile of its own."""

    def __init__(self, home=None, settings=None, env=None, flags="", input=None, web=None):
        self.home = home or tempfile.mkdtemp(prefix="surf-e2e-")
        self.keep = home is not None
        self.settings, self.extra, self.flags = dict(settings or {}), dict(env or {}), flags
        self.process, self.port, self.web = None, None, web
        self.wayland = "WAYLAND_DISPLAY" in os.environ
        self.input = input or (None if self.wayland else Input())

    def path(self, *parts):
        return os.path.join(self.home, *parts)

    @property
    def data(self):
        return self.path("data", "surf-browser")

    def set(self, **settings):
        """Writes the settings file, as SplashOS Settings does."""
        self.settings.update({k.replace("_", "-"): v for k, v in settings.items()})
        file = self.path("config/splashos/settings/com.splashos.Surf.json")
        os.makedirs(os.path.dirname(file), exist_ok=True)
        with open(file + ".new", "w") as f:
            json.dump(self.settings, f)
        os.rename(file + ".new", file)

    def settings_now(self):
        """What Surf wrote there."""
        with open(self.path("config/splashos/settings/com.splashos.Surf.json")) as f:
            return json.load(f)

    def environment(self):
        # (not Chromium's headless display: it refuses every permission)
        # Chromium takes its proxy from these as well; not from a flag, which
        # would keep Tor windows from having theirs (no web server: nowhere)
        proxy = f"127.0.0.1:{self.web.port if self.web else 9}"
        flags = f"password-store=basic remote-debugging-port={self.port} {'' if self.wayland else 'disable-gpu '}{self.flags}"
        display = "wayland" if self.wayland else "x11"
        env = dict(os.environ)
        env.update(dict.fromkeys(("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"), f"http://{proxy}"))
        env.update(NO_PROXY="", no_proxy="", SURF_TEST_CA=self.web.certificate if self.web else "")
        env.update(
            HOME=self.home, XDG_DATA_HOME=self.path("data"), XDG_CONFIG_HOME=self.path("config"),
            XDG_CACHE_HOME=self.path("cache"), XDG_STATE_HOME=self.path("state"),
            GDK_BACKEND=display, GSK_RENDERER="ngl" if self.wayland else "cairo", GTK_A11Y="atspi", GDK_DEBUG="no-portals",
            GTK_IM_MODULE="gtk-im-context-simple", LANG="C.UTF-8", LANGUAGE="en", PULSE_SERVER="unix:/nonexistent",
            SURF_OZONE=display, SURF_OS="other", SURF_CEF_FLAGS=flags, SURF_KEYRING="none",
            SURF_NO_WELCOME="1", SURF_NO_LIST_UPDATES="1", SURF_NO_EXTENSION_UPDATES="1",
        )  # fmt: skip
        for k, v in self.extra.items():
            env.pop(k, None) if v is None else env.update({k: v})
        return env

    def start(self, *args, pages=True):
        """Starts Surf and waits for its window (and its first page)."""
        for d in ("data", "config", "cache", "state", "Downloads"):
            os.makedirs(self.path(d), exist_ok=True)
        self.set(**{"start-page": "about:blank", "search-suggestions": False, **self.settings})
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.log = open(self.path("output.log"), "ab")
        self.process = subprocess.Popen(
            [binary(), *args], env=self.environment(), stdout=self.log, stderr=self.log, cwd=self.home, start_new_session=True
        )
        until("Surf's window", lambda: self.process.poll() is not None or self.windows(), 60)
        if self.process.poll() is not None:
            raise AssertionError(f"Surf ended ({self.process.returncode}):\n{self.output()[-3000:]}")
        if pages:
            until("Surf's first page", lambda: self.targets(), 30)
        return self

    def launch(self, *args, wait=20):
        """Runs Surf again, as opening a link does: the running one gets it."""
        r = subprocess.run(
            [binary(), *args], env=self.environment(), stdout=self.log, stderr=self.log, timeout=wait
        )
        return r.returncode

    def output(self):
        with open(self.path("output.log"), errors="replace") as f:
            return f.read()

    def stop(self):
        """Ends Surf as the session does (SIGTERM); its exit code."""
        if self.process is None:
            return None
        process, self.process = self.process, None
        if process.poll() is None:
            process.send_signal(signal.SIGTERM)
        try:
            return process.wait(30)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            raise AssertionError("Surf did not end on SIGTERM") from None
        finally:
            self.log.close()

    def kill(self):
        """Ends Surf as a crash does."""
        os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait()
        self.process = None
        self.log.close()

    def end(self):
        """Ends Surf, which has to go well."""
        code = self.stop()
        # (GTK 4.18's: a question over the accessibility bus about a
        # widget that has just gone; see the README's known gaps)
        known = code == -signal.SIGSEGV and "g_variant_new_object_path" in self.output()[-600:]
        if code and not known:
            raise AssertionError(f"Surf ended with {code}:\n{self.output()[-3000:]}")
        # (what a freed widget still had crashes sooner or later)
        if left := re.search(r"Finalizing .*children left:\n.*", self.output()):
            raise AssertionError(left[0])
        if known:
            print("--- GTK's known crash at the end")

    def restart(self, *args):
        self.end()
        return self.start(*args)

    def cleanup(self):
        if self.process is not None:
            self.kill()
        if not self.keep:
            shutil.rmtree(self.home, ignore_errors=True)

    # widgets

    @property
    def app(self):
        desktop = Atspi.get_desktop(0)
        for i in range(desktop.get_child_count()):
            a = desktop.get_child_at_index(i)
            # (Chromium's bridge is an application of its own, with no windows)
            if a is not None and a.get_process_id() == self.process.pid and a.get_toolkit_name() == "GTK":
                return Widget(a)
        return None

    def windows(self):
        app = self.app
        return [w for w in app.children()] if app else []

    @property
    def window(self):
        """The browser window (the newest one)."""
        # (its actions come a moment after the window)
        return until("a window", lambda: [w for w in self.windows() if "win.new-tab" in w.actions()])[-1]

    def all(self, name=None, role=None, showing=True):
        return [w for top in self.windows() for w in top.all(name, role, showing)]

    def find(self, name=None, role=None, wait=WAIT):
        what = f"{role or 'widget'} {name if isinstance(name, str) else '(matching)'}"
        try:
            return until(what, lambda: self.all(name, role), wait)[0]
        except AssertionError as e:
            raise AssertionError(f"{e}\n" + "\n".join(self.dump())) from None

    def containing(self, text, role=None, wait=WAIT):
        return self.find(lambda n: text in n, role, wait)

    def fields(self, name=None):
        """The text fields that can be typed in, of that name or with that
        placeholder."""

        def fits(w):
            return name in (None, w.name, w.node.get_attributes().get("placeholder-text"), w.node.get_description())

        return until(
            f"the field {name}",
            lambda: [w for w in self.all() if w.role in ("text", "password text", "entry") and fits(w)],
        )

    def gone(self, name, role=None, wait=WAIT):
        until(f"{name!r} to go", lambda: not self.all(name, role), wait)

    def click(self, name, role=None):
        until(f"{name!r} to work", lambda: (w := self.find(name, role)).enabled and w).click()

    def point(self, widget, button=1, times=1, dy=0, dx=0):
        """The mouse on a widget (rows of lists have no action to do). GTK
        leaves the padding of what is around it out of its place: `dy`, `dx`."""
        time.sleep(0.4)  # (a dialog may still be sliding in)
        x, y = widget.spot()
        ox, oy = self.input.geometry(self.input.windows()[-1])[:2]
        self.input.click(ox + x + dx, oy + y + dy, button, times)

    def dump(self):
        return [line for w in self.windows() for line in w.dump()]

    def do(self, action, window=None):
        """One of the window's actions (`win.find`), as its menu does."""
        (window or self.window).act(action)

    def app_do(self, action, *parameters):
        """One of the app's actions, over D-Bus as a desktop file does it."""
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        bus.call_sync(
            "com.splashos.Surf", "/com/splashos/Surf", "org.freedesktop.Application", "ActivateAction",
            GLib.Variant("(sava{sv})", (action, list(parameters), {})), None, Gio.DBusCallFlags.NONE, 10000, None,
        )  # fmt: skip

    def secret(self, name, text):
        """Types into a password row (they take no text over the
        accessibility bus)."""
        time.sleep(0.5)
        self.point(self.fields(name)[-1])
        time.sleep(0.3)
        self.keys("Ctrl+a")
        time.sleep(0.2)
        self.type(text)

    def menu(self, action, close=True):
        """Picks the item with that action of the menu that is open (GTK
        gives menu items no accessible names). `close`: Escape closes the
        menu then (and would close a dialog that the action opens)."""

        def holder():
            for top in self.windows():
                for w in top.tree():
                    if w.role != "frame" and action in w.actions():
                        return w

        until(f"a menu with {action}", holder).act(action)
        if close:
            self.keys("Esc")

    def dialog(self, name):
        return self.find(name, "dialog")

    def close(self, dialog):
        """Closes a dialog: its Close button, or Escape."""
        buttons = self.dialog(dialog).all("Close", "button")
        buttons[0].click() if buttons else self.keys("Esc")
        self.gone(dialog, "dialog")

    def choose_file(self, path):
        """Answers GTK's file dialog."""
        until("the file dialog", lambda: [w for w in self.windows() if w.role in ("dialog", "file chooser")])
        time.sleep(0.5)
        self.keys("Ctrl+l")
        fields = until("its field", lambda: [w for w in self.windows()[-1].all(role="text")])
        fields[0].write(path)
        self.keys("Enter")
        # (GTK crashes when it is asked about the dialog just as that goes)
        time.sleep(1.5)
        gone = lambda: not [w for w in self.windows() if w.role in ("dialog", "file chooser")]  # noqa: E731
        try:
            until("it to close", gone, 4)
        except AssertionError:  # (its list of matching names took the Enter)
            self.keys("Enter")
            until("it to close", gone)

    def answer(self, text, button):
        """Presses a button of the question that says `text`."""
        self.containing(text)

        def there():
            """The button in that question, not one of the window's."""
            asked = [w for role in ("alert", "dialog") for w in self.all(role=role) if w.all(lambda n: text in n)]
            return next((b for w in asked[::-1] for b in w.all(button, "button") if b.enabled), None)

        until(f"{button!r} under {text!r}", there).click()
        until(f"{text!r} to go", lambda: not self.all(lambda n: text in n, "label"))

    def keys(self, combo):
        self.input.keys(combo)

    def type(self, text):
        self.input.type(text)

    @property
    def address(self):
        return next(w for w in self.window.all(role="text") if "activate-primary-icon" in w.actions())

    def tabs(self):
        return [t.name for t in self.window.all(role="page tab")]

    # pages

    def targets(self, kind="page"):
        with urllib.request.urlopen(f"http://127.0.0.1:{self.port}/json", timeout=5) as r:
            return [t for t in json.load(r) if t["type"] == kind]

    def page(self, url=None, wait=WAIT, old=()):
        """The page at `url` (a start of it, or a function), once loaded;
        none that began at one of the times `old`."""

        def look():
            for t in self.targets():
                if url is None or (url(t["url"]) if callable(url) else t["url"].startswith(url)):
                    page = Page(t)
                    if page.js("document.readyState") == "complete" and page.js("performance.timeOrigin") not in old:
                        return page
                    page.close()

        return until(f"the page {url}", look, wait)

    def go(self, url):
        """Types an address, and gives its page."""
        # (`http://site/` is not `http://site/two`)
        here = (lambda u: u == url) if url.endswith("/") else url
        old = self.began(url)
        self.enter(url)
        try:
            return self.page(here, WAIT / 2, old)
        except AssertionError:  # (a busy computer lost the Enter)
            self.enter(url)
            return self.page(here, old=old)

    def began(self, url):
        """When the pages there are now began: another tab may be at this
        address already, and `go` is about the one that goes there."""
        times = []
        for t in [] if "#" in url else self.targets():
            try:
                page = Page(t)
                page.sock.settimeout(1)  # (one that is stuck)
                times.append(page.js("performance.timeOrigin"))
                page.close()
            except (OSError, PageError):
                pass
        return times

    def enter(self, text):
        """Types into the address bar, and Enter."""
        self.keys("Ctrl+l")
        self.address.write(text)
        self.keys("Enter")

    def origin(self, page):
        """Where the page is on the screen."""
        x, y, w, h = self.input.geometry(self.input.windows()[0])
        iw, ih = page.js("[innerWidth, innerHeight]")
        return x + (w - iw) / 2, y + h - ih

    def spot(self, page, selector):
        """The middle of an element, on the screen."""
        ox, oy = self.origin(page)
        x, y = page.js(
            f"(() => {{ const r = document.querySelector({json.dumps(selector)}).getBoundingClientRect();"
            " return [r.x + r.width / 2, r.y + r.height / 2] })()"
        )
        return ox + x, oy + y

    def press(self, page, selector, button=1, times=1):
        """The mouse, on an element of the page (Chromium drops what comes
        before a new page has drawn)."""
        page.js(
            "new Promise(r => { setTimeout(r, 1500); requestAnimationFrame(() => requestAnimationFrame(() =>"
            " setTimeout(r, 100))) })"
        )
        self.input.click(*self.spot(page, selector), button, times)


KEYS = {}


def crx(files, key=None):
    """An extension as the Web Store packs it (signed with a new key, or the
    one of this name: another version of it): its id and the package."""
    with tempfile.TemporaryDirectory() as folder:
        def openssl(*args, text=None):
            return subprocess.run(["openssl", *args], input=text, check=True, capture_output=True, cwd=folder).stdout

        if key in KEYS:
            with open(os.path.join(folder, "key"), "wb") as f:
                f.write(KEYS[key])
        else:
            openssl("genrsa", "-out", "key", "2048")
            if key:
                with open(os.path.join(folder, "key"), "rb") as f:
                    KEYS[key] = f.read()
        key = openssl("rsa", "-in", "key", "-pubout", "-outform", "DER")
        with zipfile.ZipFile(os.path.join(folder, "zip"), "w") as z:
            for name, text in files.items():
                z.writestr(name, text)
        with open(os.path.join(folder, "zip"), "rb") as f:
            packed = f.read()

        def number(n):
            out = b""
            while n > 127:
                n, out = n >> 7, out + bytes([n & 127 | 128])
            return out + bytes([n])

        field = lambda n, data: number(n << 3 | 2) + number(len(data)) + data  # noqa: E731
        digest = hashlib.sha256(key).digest()[:16]
        signed = field(1, digest)
        text = b"CRX3 SignedData\0" + struct.pack("<I", len(signed)) + signed + packed
        proof = field(1, key) + field(2, openssl("dgst", "-sha256", "-sign", "key", text=text))
        header = field(2, proof) + field(10000, signed)
        name = "".join(chr(97 + int(c, 16)) for c in digest.hex())
        return name, b"Cr24" + struct.pack("<II", 3, len(header)) + header + packed


class SurfTest(unittest.TestCase):
    """Tests sharing one Surf and one web server (`web.pages`)."""

    settings, env, flags, pages = {}, {}, "", {}
    wayland = False  # in a Wayland session: no keyboard and mouse there
    longMessage = True

    @classmethod
    def setUpClass(cls):
        cls.web = Web()
        cls.addClassCleanup(cls.web.close)
        cls.web.pages.update(cls.pages)
        cls.surf = Surf(settings=cls.settings, env=cls.env, flags=cls.flags, web=cls.web)
        cls.addClassCleanup(cls.surf.cleanup)
        cls.before()
        cls.surf.start()

    def tearDown(self):
        """A test that failed leaves no dialog to the next one."""
        for _ in range(4):
            if self.surf.process is None or self.surf.process.poll() is not None or not any(d.showing for role in ("dialog", "alert") for d in self.surf.all(role=role)):
                break
            self.surf.keys("Esc")
            time.sleep(0.5)

    @classmethod
    def before(cls):
        """Files the profile starts with."""

    @classmethod
    def tearDownClass(cls):
        if cls.surf.process is not None:
            cls.surf.end()
        bad = [line for line in cls.surf.output().splitlines() if "panic: " in line or "CRITICAL" in line]
        if bad:
            raise AssertionError("Surf complained:\n" + "\n".join(bad))

    def run(self, result=None):
        before = len(result.failures) + len(result.errors)
        super().run(result)
        if len(result.failures) + len(result.errors) > before and self.surf.process is not None:
            try:
                print(f"--- {self.id()}: widgets\n" + "\n".join(self.surf.dump()))
                print("--- output\n" + self.surf.output()[-2000:])
            except Exception as e:  # noqa: BLE001 (only for reading)
                print(e)
