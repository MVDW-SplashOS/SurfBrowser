"""A mouse and keys in the tests' own Wayland session: KWin's fake input protocol,
spoken over the socket (there is no XTEST there)."""

import os
import socket
import struct
import time

# (linux/input-event-codes.h)
LEFT, RIGHT = 0x110, 0x111
KEYS = {"Escape": 1, "Enter": 28, "Up": 103, "Down": 108}


class WaylandInput:
    def __init__(self):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
        self.socket.settimeout(5)
        # wl_display.get_registry(2), wl_display.sync(3)
        self.send(1, 1, struct.pack("<I", 2))
        self.send(1, 0, struct.pack("<I", 3))
        found, data = None, b""
        while True:
            data += self.socket.recv(65536)
            object = None
            while len(data) >= 8 and len(data) >= (size := struct.unpack_from("<I", data, 4)[0] >> 16):
                object, word = struct.unpack_from("<II", data)
                if object == 2 and word & 0xFFFF == 0:
                    name, length = struct.unpack_from("<II", data, 8)
                    if data[16 : 16 + length - 1] == b"org_kde_kwin_fake_input":
                        found = name
                data = data[size:]
                if object == 3:
                    break
            if object == 3:
                break
        if found is None:
            raise RuntimeError("the compositor has no fake input")
        self.send(2, 0, struct.pack("<I", found) + self.text("org_kde_kwin_fake_input") + struct.pack("<II", 4, 4))
        self.send(4, 0, self.text("Surf") + self.text("tests"))

    @staticmethod
    def text(value):
        data = value.encode() + b"\0"
        return struct.pack("<I", len(data)) + data + b"\0" * (-len(data) % 4)

    def send(self, object, opcode, data):
        self.socket.sendall(struct.pack("<II", object, (8 + len(data)) << 16 | opcode) + data)

    def move(self, x, y):
        self.send(4, 9, struct.pack("<ii", int(x * 256), int(y * 256)))
        time.sleep(0.05)

    def touch(self, id, places):
        """A finger put down at the first of these, moved over the others and
        (unless the last is None: the compositor takes it) lifted."""
        for i, at in enumerate(places):
            if at is None:
                self.send(4, 7, b"")
                return
            self.send(4, 5 if i else 4, struct.pack("<Iii", id, int(at[0] * 256), int(at[1] * 256)))
            self.send(4, 8, b"")
            time.sleep(0.03)
        self.send(4, 6, struct.pack("<I", id))
        self.send(4, 8, b"")
        time.sleep(0.05)

    def key(self, name):
        for down in (1, 0):
            self.send(4, 10, struct.pack("<II", KEYS[name], down))
            time.sleep(0.05)

    def click(self, x, y, button=LEFT):
        self.move(x - 3, y)
        self.move(x, y)
        for down in (1, 0):
            self.send(4, 2, struct.pack("<II", button, down))
            time.sleep(0.08)
