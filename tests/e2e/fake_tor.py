#!/usr/bin/env python3
"""Stands in for tor (SURF_TOR): its log lines, a SOCKS proxy that gives every
site to SURF_E2E_WEB (host:port), and a control port with one circuit."""

import os
import re
import select
import socket
import sys
import threading
import time

args = sys.argv[1:]
option = lambda name: args[args.index(name) + 1]  # noqa: E731
folder = os.path.dirname(option("--ControlPortWriteToFile"))
sites = []


def say(line):
    print(time.strftime("%b %d %H:%M:%S.000"), line, flush=True)


def pump(a, b):
    while True:
        for s in select.select([a, b], [], [])[0]:
            data = s.recv(65536)
            if not data:
                return
            (b if s is a else a).sendall(data)


def socks(c):
    with c:
        c.recv(1 + 1 + c.recv(2, socket.MSG_PEEK)[1])
        c.sendall(b"\x05\x02")  # name and password: Surf's one per site
        login = c.recv(1024)
        sites.append(login[2 : 2 + login[1]].decode())
        c.sendall(b"\x01\x00")
        request = c.recv(1024)
        if request[3] != 3:
            return
        host, port = os.environ["SURF_E2E_WEB"].split(":")
        with socket.create_connection((host, int(port))) as web:
            c.sendall(b"\x05\x00\x00\x01\0\0\0\0\0\0")
            pump(c, web)


def control(c):
    path = ",".join(f"${str(i) * 40}~relay{i}" for i in (1, 2, 3))
    with c, c.makefile("rwb") as f:
        for line in f:
            command = line.decode().strip()
            if command == "GETINFO circuit-status":
                lines = [
                    f'{i} BUILT {path} PURPOSE={"HS_CLIENT_REND" if s.endswith(".onion") else "GENERAL"} TIME_CREATED=2026-01-01T00:00:0{i} SOCKS_USERNAME="{s}" SOCKS_PASSWORD="0"'
                    for i, s in enumerate(dict.fromkeys(sites), 1)
                ]
                # (a site on the ordinary web: two routes at once)
                both = [x.replace("PURPOSE=GENERAL", f"PURPOSE=CONFLUX_LINKED CONFLUX_ID=AB CONFLUX_RTT={n}") for x in lines if "GENERAL" in x for n in (10, 20)]
                lines = [x for x in lines if "GENERAL" not in x] + both
                answer = "\r\n".join(["250+circuit-status=", *lines, ".", "250 OK"])
            elif command.startswith("CLOSECIRCUIT"):
                sites.clear()
                answer = "250 OK"
            elif command.startswith("GETINFO ns/id/"):
                answer = f"250+{command[8:]}=\r\nr relay AAAA BBBB 2026-01-01 00:00:00 10.0.0.1 9001 0\r\n.\r\n250 OK"
            elif command.startswith("GETINFO ip-to-country/"):
                answer = f"250-{command[8:]}=de\r\n250 OK"
            else:
                answer = "250 OK"
            f.write(answer.encode() + b"\r\n")
            f.flush()


def serve(port, handle):
    s = socket.create_server(("127.0.0.1", port))

    def accept():
        while True:
            threading.Thread(target=handle, args=[s.accept()[0]], daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()
    return s.getsockname()[1]


if os.environ.get("SURF_E2E_TOR_FAILS"):
    say("[err] No network here. Sorry")
    sys.exit(1)
serve(int(re.search(r":(\d+)", option("--SocksPort"))[1]), socks)
port = serve(0, control)
with open(option("--CookieAuthFile"), "wb") as f:
    f.write(b"x" * 32)
with open(os.path.join(folder, "controlport"), "w") as f:
    f.write(f"PORT=127.0.0.1:{port}\n")
for percent, what in ((5, "conn"), (50, "loading_descriptors"), (100, "done")):
    say(f"[notice] Bootstrapped {percent}% ({what}): {what.capitalize()}")
    time.sleep(0.5)
while True:
    time.sleep(60)
