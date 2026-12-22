#!/usr/bin/env python3
"""Stands in for SplashOS's Downloads: says where files go and writes what it
is told to argv[1]. A line on stdin (`Pause`, `Resume url path total`,
`Cancel`) is a button pressed there; `Detect id extension` and `Ask` change
what it answers from then on."""

import sys

from gi.repository import Gio, GLib

folder, log = sys.argv[1], open(sys.argv[2], "a", buffering=1)
NAME, PATH, IFACE = "com.splashos.Downloads", "/com/splashos/Downloads", "com.splashos.Downloads1"
XML = f"""<node><interface name="{IFACE}">
<method name="Plan"><arg type="s"/><arg type="s"/><arg type="s"/><arg type="s"/>
  <arg type="s" direction="out"/><arg type="b" direction="out"/></method>
<method name="Track"><arg type="s"/><arg type="s"/><arg type="s"/><arg type="x"/><arg type="s" direction="out"/></method>
<method name="Progress"><arg type="s"/><arg type="x"/><arg type="x"/><arg type="x"/><arg type="s"/></method>
<method name="Detect"><arg type="s"/><arg type="a(sss)" direction="out"/></method>
<method name="Fetch"><arg type="s"/><arg type="s"/><arg type="s"/></method>
<method name="Show"/></interface>
<interface name="org.freedesktop.Application">
<method name="Open"><arg type="as"/><arg type="a{{sv}}"/></method></interface></node>"""
ANSWERS = {
    "Plan": lambda: GLib.Variant("(sb)", (folder, False)),
    "Track": lambda: GLib.Variant("(s)", ("job1",)),
    "Detect": lambda: GLib.Variant("(a(sss))", ([("video", "Video", "mp4")],)),
}
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def called(bus, sender, path, iface, method, args, invocation):
    print(method, *args.unpack(), file=log)
    invocation.return_value(ANSWERS[method]() if method in ANSWERS else None)


def pressed(channel, _):
    words = channel.readline().split()
    if not words:
        return False
    if words[0] == "Detect":
        found = [(words[1], words[1].title(), words[2])] if len(words) > 1 else []
        ANSWERS["Detect"] = lambda: GLib.Variant("(a(sss))", (found,))
        print("ok", file=log)
        return True
    if words[0] == "Ask":
        ANSWERS["Plan"] = lambda: GLib.Variant("(sb)", (folder, True))
        return True
    args = GLib.Variant("(s)", ("job1",))
    if words[0] == "Resume":
        args = GLib.Variant("(sssx)", ("job1", words[1], words[2], int(words[3])))
    bus.emit_signal(None, PATH, IFACE, words[0], args)
    return True


for interface in Gio.DBusNodeInfo.new_for_xml(XML).interfaces:
    bus.register_object(PATH, interface, called, None, None)
Gio.bus_own_name_on_connection(bus, NAME, Gio.BusNameOwnerFlags.NONE, None, None)
GLib.io_add_watch(sys.stdin, GLib.PRIORITY_DEFAULT, GLib.IO_IN, pressed)
print("ready", file=log)
GLib.MainLoop().run()
