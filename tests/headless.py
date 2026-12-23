#!/usr/bin/env python3
"""headless.py <command ...>: runs it away from the desktop, with a display
and a session bus of its own: KWin without a screen when it is installed
(graphics card buffers work there, in software), else Xvfb. For the unit
tests, which need a display but show nothing:

  tests/headless.py cargo test --workspace"""

import os
import shutil
import subprocess
import sys
import tempfile

# (a bus that starts no services: no desktop portals, no keyring)
BUS = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><policy context="default">
<allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/>
</policy></busconfig>"""
HERE = os.path.dirname(os.path.realpath(__file__))


def main():
    command = sys.argv[1:]
    if command and command[0] == "--inside":
        sys.path.insert(0, os.path.join(HERE, "e2e"))
        from run import in_wayland

        run = lambda: subprocess.run(command[1:]).returncode  # noqa: E731
        if shutil.which("kwin_wayland"):
            return in_wayland(run)
        return subprocess.run(["xvfb-run", "-a", *command[1:]], env=dict(os.environ, GDK_BACKEND="x11")).returncode
    if not command:
        print(__doc__)
        return 2
    runtime = tempfile.mkdtemp(prefix="surf-unit-")
    env = dict(
        os.environ, XDG_RUNTIME_DIR=runtime, GDK_DEBUG="no-portals", ADW_DISABLE_PORTAL="1",
        GSETTINGS_BACKEND="memory", PULSE_SERVER="unix:/nonexistent",
    )  # fmt: skip
    for k in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS", "XAUTHORITY"):
        env.pop(k, None)
    config = os.path.join(runtime, "bus.conf")
    with open(config, "w") as f:
        f.write(BUS)
    try:
        inside = [sys.executable, os.path.realpath(__file__), "--inside", *command]
        return subprocess.run(["dbus-run-session", "--config-file=" + config, "--", *inside], env=env).returncode
    finally:
        shutil.rmtree(runtime, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
