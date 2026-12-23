#!/usr/bin/env python3
"""Stands in for the desktop's keyring (the Secret Service), closed at first.
A line on stdin says what its next question is answered with (`yes` or `no`),
closes it again (`lock`), has it fail from then on (`break`, `mend`), or puts
a secret in it (`keep SECRET NAME=VALUE...`)."""

import sys

from gi.repository import Gio, GLib

ROOT, NAME = "/org/freedesktop/secrets", "org.freedesktop.secrets"
SERVICE, COLLECTION, ITEM, PROMPT = (f"org.freedesktop.Secret.{n}" for n in ("Service", "Collection", "Item", "Prompt"))
XML = f"""<node><interface name="{SERVICE}">
<method name="OpenSession"><arg type="s"/><arg type="v"/><arg type="v" direction="out"/><arg type="o" direction="out"/></method>
<method name="SearchItems"><arg type="a{{ss}}"/><arg type="ao" direction="out"/><arg type="ao" direction="out"/></method>
<method name="Unlock"><arg type="ao"/><arg type="ao" direction="out"/><arg type="o" direction="out"/></method>
<method name="GetSecrets"><arg type="ao"/><arg type="o"/><arg type="a{{o(oayays)}}" direction="out"/></method>
<method name="ReadAlias"><arg type="s"/><arg type="o" direction="out"/></method>
<method name="CreateCollection"><arg type="a{{sv}}"/><arg type="s"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
</interface><interface name="{COLLECTION}">
<method name="CreateItem"><arg type="a{{sv}}"/><arg type="(oayays)"/><arg type="b"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
</interface><interface name="{ITEM}">
<method name="Delete"><arg type="o" direction="out"/></method><property name="Attributes" type="a{{ss}}" access="read"/>
</interface><interface name="{PROMPT}"><method name="Prompt"><arg type="s"/></method></interface></node>"""
KINDS = {i.name: i for i in Gio.DBusNodeInfo.new_for_xml(XML).interfaces}
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
state = {"open": False, "made": False, "answer": True, "count": 0, "broken": False}
items = {}  # path: (attributes, secret, registration)


def prompt(then):
    """A question of ours; `then` happens on yes."""
    state["count"] += 1
    path = f"{ROOT}/prompt/p{state['count']}"

    def asked(_, sender, path, iface, method, args, invocation):
        invocation.return_value(None)
        if state["answer"]:
            then()
        bus.emit_signal(None, path, PROMPT, "Completed", GLib.Variant("(bv)", (not state["answer"], GLib.Variant("s", ""))))

    bus.register_object(path, KINDS[PROMPT], asked, None, None)
    return path


def called(_, sender, path, iface, method, args, invocation):
    a, v = args.unpack(), GLib.Variant
    if state["broken"] and method in ("GetSecrets", "CreateItem", "Delete"):
        return invocation.return_dbus_error("org.example.Broken", "it is broken")
    if method == "OpenSession":
        out = v("(vo)", (v("s", ""), ROOT + "/session/s"))
    elif method == "SearchItems":
        found = [p for p, (attributes, _, _) in items.items() if a[0].items() <= attributes.items()]
        out = v("(aoao)", (found, []) if state["open"] else ([], found))
    elif method == "Unlock":
        opened = state["open"]
        out = v("(aoo)", (a[0] if opened else [], "/" if opened else prompt(lambda: state.update(open=True))))
    elif method == "GetSecrets":
        out = v("(a{o(oayays)})", ({p: (a[1], b"", items[p][1], "text/plain") for p in a[0] if p in items},))
    elif method == "ReadAlias":
        out = v("(o)", (ROOT + "/collection/login" if state["made"] else "/",))
    elif method == "CreateCollection":
        out = v("(oo)", ("/", prompt(lambda: state.update(open=True, made=True))))
    elif method == "CreateItem":
        attributes = a[0][ITEM + ".Attributes"]
        path = next((p for p, i in items.items() if i[0] == attributes), None)
        if path is None:
            state["count"] += 1
            path = f"{ROOT}/collection/login/i{state['count']}"
            of = lambda _b, _s, p, _i, _n: GLib.Variant("a{ss}", items[p][0])  # noqa: E731
            made = bus.register_object(path, KINDS[ITEM], called, of, None)
        else:
            made = items[path][2]
        items[path] = (attributes, bytes(a[1][2]), made)
        out = v("(oo)", (path, "/"))
    else:  # Delete
        bus.unregister_object(items.pop(path)[2])
        out = v("(o)", ("/",))
    invocation.return_value(out)


def told(channel, _):
    word = channel.readline().strip()
    if word.startswith("keep "):
        _, secret, *attributes = word.split()
        state["count"] += 1
        path = f"{ROOT}/collection/login/i{state['count']}"
        of = lambda _b, _s, p, _i, _n: GLib.Variant("a{ss}", items[p][0])  # noqa: E731
        items[path] = (dict(a.split("=") for a in attributes), secret.encode(), bus.register_object(path, KINDS[ITEM], called, of, None))
        return True
    if word == "lock":
        state["open"] = False
    elif word in ("break", "mend"):
        state["broken"] = word == "break"
    elif word:
        state["answer"] = word == "yes"
    return bool(word)


bus.register_object(ROOT, KINDS[SERVICE], called, None, None)
bus.register_object(ROOT + "/collection/login", KINDS[COLLECTION], called, None, None)
Gio.bus_own_name_on_connection(bus, NAME, Gio.BusNameOwnerFlags.NONE, None, None)
GLib.io_add_watch(sys.stdin, GLib.PRIORITY_DEFAULT, GLib.IO_IN, told)
GLib.MainLoop().run()
