#!/usr/bin/env python3
"""The end-to-end tests: a real Surf, headless.

  tests/e2e/run.py [-j N] [--cef DIR] [--part I/N] [name ...]     all, or those whose class or file fits

Every test class runs on an X server (Xvfb) and session bus of its own, with
an empty XDG_RUNTIME_DIR, so none can reach the desktop you are on. Build
first (cargo build), or name a build with SURF_E2E_BINARY.

cargo build comes with stock CEF. Surf's own (the cef-* releases) can do more:
permission prompts, sign-ins, clearing cookies, extensions' tabs. --cef names
an unpacked one to run with (its Release and Resources folders); tests that
need it are skipped without.

Needs: xvfb, dbus, at-spi2-core, libxtst6, python3-gi, gir1.2-atspi-2.0."""

import argparse
import atexit
import concurrent.futures
import glob
import importlib
import inspect
import os
import shutil
import resource
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.realpath(__file__))


def classes():
    """`file.Class` of every test class (read, not imported)."""
    import ast

    for path in sorted(glob.glob(os.path.join(HERE, "test_*.py"))):
        module = os.path.basename(path)[:-3]
        with open(path) as f:
            for node in ast.parse(f.read()).body:
                if isinstance(node, ast.ClassDef) and node.name.endswith("Test"):
                    yield f"{module}.{node.name}"


def end(p):
    """Ends a program. Xvfb can miss the signal, when a client goes at the
    same moment: then it is killed."""
    p.terminate()
    try:
        p.wait(10)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()


def ask(bus, name, path, method, *args):
    """A call on the bus at an address; what it answers, None if it cannot."""
    from gi.repository import Gio, GLib

    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    interface, method = method.rsplit(".", 1)
    try:
        connection = Gio.DBusConnection.new_for_address_sync(bus, flags, None, None)
        try:
            values = GLib.Variant(*args) if args else None
            return connection.call_sync(name, path, interface, method, values, None, 0, 10000, None).unpack()
        finally:
            connection.close_sync(None)
    except GLib.Error:
        return None


def accessibility():
    """Sees to it that the widgets can be read. The buses start the two
    services themselves, but not everywhere (Fedora: one may not, the other
    asks systemd, which is not in this session): then they are started here.
    Returns what was."""
    started = []

    def service(file, answers, **env):
        if answers():
            return
        path = os.path.join("/usr/share/dbus-1", file)
        if not os.path.exists(path):
            return  # (the tests say what they miss)
        with open(path) as f:
            command = next(line[5:].split() for line in f if line.startswith("Exec="))
        started.append(subprocess.Popen(command, env=dict(os.environ, **env)))
        end = time.time() + 10
        while not answers() and time.time() < end:
            time.sleep(0.05)

    session = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    address = lambda: ask(session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus.GetAddress")  # noqa: E731
    service("services/org.a11y.Bus.service", address)
    if bus := address():
        root = ("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root")
        registry = lambda: ask(bus[0], *root, "org.a11y.atspi.Accessible.GetChildren")  # noqa: E731
        service("accessibility-services/org.a11y.atspi.Registry.service", registry, AT_SPI_BUS_ADDRESS=bus[0])
    return started


def inside(name):
    """In the session run_class made: an X server, then the tests."""
    sys.path.insert(0, HERE)
    module, cls = name.split(".")
    found = getattr(importlib.import_module(module), cls)
    assert inspect.isclass(found)
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(found)

    def run():
        services = accessibility()
        try:
            return 0 if unittest.TextTestRunner(verbosity=2, stream=sys.stdout).run(suite).wasSuccessful() else 1
        finally:
            for p in reversed(services):
                end(p)

    if found.wayland:
        return in_wayland(run)
    read, write = os.pipe()
    x = subprocess.Popen(
        ["Xvfb", "-displayfd", str(write), "-screen", "0", "1280x900x24", "-nolisten", "tcp"],
        pass_fds=[write], stderr=subprocess.DEVNULL,
    )  # fmt: skip
    os.close(write)
    os.environ["DISPLAY"] = ":" + os.read(read, 16).decode().strip()
    subprocess.run(["dbus-update-activation-environment", "DISPLAY"], check=False)
    manager = subprocess.Popen([sys.executable, os.path.join(HERE, "wm.py")])
    try:
        return run()
    finally:
        end(manager)
        end(x)


def in_wayland(run):
    """A KWin without a screen (it draws with software GL, but as with a GPU)."""
    if not shutil.which("kwin_wayland"):
        print("skipped: no kwin_wayland")
        return 0
    name = "surf-test"
    kwin = subprocess.Popen(
        ["kwin_wayland", "--virtual", "--no-lockscreen", "--no-global-shortcuts", "--socket", name],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        # (no permission checks: pointer.py gives it input)
        env=dict(os.environ, KWIN_WAYLAND_NO_PERMISSION_CHECKS="1", XDG_CONFIG_HOME=os.environ["XDG_RUNTIME_DIR"], XDG_CACHE_HOME=os.environ["XDG_RUNTIME_DIR"]),
    )  # fmt: skip
    try:
        for _ in range(100):
            if os.path.exists(os.path.join(os.environ["XDG_RUNTIME_DIR"], name)):
                break
            time.sleep(0.1)
        os.environ["WAYLAND_DISPLAY"] = name
        return run()
    finally:
        end(kwin)


def with_cef(binary, cef, into):
    """The browser beside another CEF, in the folder `into`."""
    os.makedirs(into)
    for part in ("Release", "Resources"):
        for name in os.listdir(os.path.join(cef, part)):
            os.symlink(os.path.join(os.path.realpath(cef), part, name), os.path.join(into, name))
    # (copies: /proc/self/exe is where Chromium looks for the rest)
    embedder = os.path.join(os.path.dirname(binary), "examples/embedder")
    if os.path.exists(embedder):
        shutil.copy2(embedder, into)
    return shutil.copy2(binary, os.path.join(into, "surf-browser"))


def remove(runtime):
    """Deletes an XDG_RUNTIME_DIR, but nothing that is mounted in it: services
    of the bus may show the user's own files there (the document portal in
    doc/, network shares in gvfs/), and deleting those deletes the originals."""
    with open("/proc/self/mounts") as f:
        there = [line.split()[1] for line in f]
    for folder in sorted((m for m in there if m.startswith(runtime + "/")), reverse=True):
        for unmount in ("fusermount3", "fusermount"):
            if shutil.which(unmount) and subprocess.run([unmount, "-uz", folder], stderr=subprocess.DEVNULL).returncode == 0:
                break
    # (what is still mounted, or was only just, is another file system)
    subprocess.run(["rm", "-rf", "--one-file-system", "--", runtime], stderr=subprocess.DEVNULL)


def run_class(name):
    runtime = tempfile.mkdtemp(prefix="surf-run-")
    env = dict(os.environ, XDG_RUNTIME_DIR=runtime, XDG_CURRENT_DESKTOP="headless-test", GDK_DEBUG="no-portals")
    # (the desktop's settings are neither read nor changed: a screen reader's,
    # say, would put the pages among the widgets)
    env["GSETTINGS_BACKEND"] = "memory"
    for k in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS", "XAUTHORITY"):
        env.pop(k, None)
    # (by these Chromium knows GNOME and KDE, and asks them for the proxy: it
    # would pass over the tests' and go to the internet)
    for k in ("DESKTOP_SESSION", "GDMSESSION", "GNOME_DESKTOP_SESSION_ID", "KDE_FULL_SESSION", "KDE_SESSION_VERSION"):
        env.pop(k, None)
    start = time.time()
    # (to a file: services of the bus may outlive it and hold a pipe open)
    with tempfile.TemporaryFile("w+", errors="replace") as out:
        try:
            code = subprocess.run(
                ["dbus-run-session", "--", sys.executable, os.path.realpath(__file__), "--inside", name],
                env=env, stdout=out, stderr=out, stdin=subprocess.DEVNULL, timeout=600,
            ).returncode  # fmt: skip
        except subprocess.TimeoutExpired:
            code = "timeout"
        out.seek(0)
        text = out.read()
    remove(runtime)
    return name, code, time.time() - start, text


def part(text):
    """`2/4` as (2, 4)."""
    i, n = map(int, text.split("/"))
    if not 1 <= i <= n:
        raise ValueError(text)
    return i, n


def main():
    # (a crash is reported here; its core file would only fill the disk)
    if "SURF_E2E_CORES" not in os.environ:
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("-j", type=int, default=max(1, min(6, (os.cpu_count() or 1) // 3)), help="classes at once")
    p.add_argument("-v", action="store_true", help="show the output of tests that pass too")
    p.add_argument("--cef", metavar="DIR", help="run with this CEF distribution")
    p.add_argument("--part", metavar="I/N", type=part, default=(1, 1), help="only the I-th of N parts, for N machines side by side")
    p.add_argument("--inside", help=argparse.SUPPRESS)
    p.add_argument("names", nargs="*")
    args = p.parse_args()
    if args.inside:
        return inside(args.inside)
    wanted = [c for c in classes() if not args.names or any(n.lower() in c.lower() for n in args.names)]
    if not wanted:
        p.error("no such tests")
    # (every N-th: the slow ones of a file end up in different parts)
    wanted = wanted[args.part[0] - 1 :: args.part[1]]
    if args.cef:
        folder = tempfile.mkdtemp(prefix="surf-app-")
        atexit.register(shutil.rmtree, folder, ignore_errors=True)
        built = os.environ.get("SURF_E2E_BINARY") or os.path.join(HERE, "../../target/debug/surf-browser")
        os.environ["SURF_E2E_BINARY"] = with_cef(built, args.cef, os.path.join(folder, "app"))
        os.environ["SURF_E2E_OWN_CEF"] = "1"
    failed = []
    with concurrent.futures.ThreadPoolExecutor(args.j) as pool:
        for future in concurrent.futures.as_completed([pool.submit(run_class, c) for c in wanted]):
            name, code, seconds, text = future.result()
            print(f"{'ok    ' if code == 0 else 'FAILED'} {name} ({seconds:.0f} s)", flush=True)
            if code != 0:
                failed.append(name)
            if code != 0 or args.v:
                print(text, flush=True)
    print(f"{len(wanted) - len(failed)} of {len(wanted)} classes passed" + "".join(f"\n  failed: {f}" for f in failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
