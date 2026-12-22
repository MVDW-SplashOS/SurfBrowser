"""The least of a window manager: full screen, maximizing and activating.
Without one, GTK's windows in Xvfb never get to be any of these."""

import ctypes
import struct

x = ctypes.CDLL("libX11.so.6")
x.XOpenDisplay.restype = ctypes.c_void_p
x.XDefaultRootWindow.restype = x.XInternAtom.restype = x.XCreateSimpleWindow.restype = ctypes.c_ulong
ON_ERROR = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p)(lambda d, e: 0)
CLIENT_MESSAGE, DESTROYED, NOTIFY = 33, 17, 1 << 19
STATES = ("FULLSCREEN", "MAXIMIZED_VERT", "MAXIMIZED_HORZ", "FOCUSED")


def run():
    d = ctypes.c_void_p(x.XOpenDisplay(None))
    x.XSetErrorHandler(ON_ERROR)
    root = x.XDefaultRootWindow(d)
    atom = lambda name: x.XInternAtom(d, name.encode(), 0)  # noqa: E731

    def put(window, name, kind, values):
        """(a property of 32 bits is of longs to Xlib)"""
        data = (ctypes.c_ulong * max(len(values), 1))(*values)
        x.XChangeProperty(d, ctypes.c_ulong(window), ctypes.c_ulong(atom(name)), ctypes.c_ulong(atom(kind)), 32, 0, data, len(values))

    def geometry(window):
        out = [ctypes.c_ulong()] + [ctypes.c_int() for _ in range(6)]
        x.XGetGeometry(d, ctypes.c_ulong(window), *(ctypes.byref(v) for v in out))
        return tuple(v.value for v in out[1:5])

    me = x.XCreateSimpleWindow(d, ctypes.c_ulong(root), -10, -10, 1, 1, 0, 0, 0)
    for window in (root, me):
        put(window, "_NET_SUPPORTING_WM_CHECK", "WINDOW", [me])
    states = {atom(f"_NET_WM_STATE_{s}"): s for s in STATES}
    put(root, "_NET_SUPPORTED", "ATOM", [atom("_NET_WM_STATE"), atom("_NET_ACTIVE_WINDOW"), *states])
    x.XSelectInput(d, ctypes.c_ulong(root), NOTIFY)
    screen = geometry(root)
    now, before = {}, {}
    event = ctypes.create_string_buffer(192)
    while True:
        x.XNextEvent(d, event)
        kind = struct.unpack_from("i", event)[0]
        if kind == DESTROYED:
            gone = struct.unpack_from("Q", event, 40)[0]
            now.pop(gone, None), before.pop(gone, None)
        if kind != CLIENT_MESSAGE:
            continue
        window, message = struct.unpack_from("QQ", event, 32)
        data = struct.unpack_from("5Q", event, 56)
        if message == atom("_NET_ACTIVE_WINDOW"):
            x.XRaiseWindow(d, ctypes.c_ulong(window))
            x.XSetInputFocus(d, ctypes.c_ulong(window), 1, 0)
        if message != atom("_NET_WM_STATE"):
            continue
        old = now.get(window, set())
        asked = {states[a] for a in data[1:3] if a in states}
        new = {0: old - asked, 1: old | asked, 2: old ^ asked}[data[0]]
        if not old:
            before[window] = geometry(window)
        put(window, "_NET_WM_STATE", "ATOM", [atom(f"_NET_WM_STATE_{s}") for s in new])
        x.XMoveResizeWindow(d, ctypes.c_ulong(window), *(screen if new - {"FOCUSED"} else before[window]))
        now[window] = new


if __name__ == "__main__":
    run()
