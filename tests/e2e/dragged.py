"""Another app's window, to drag from: a file, formatted text, an address."""

import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402


def source(name, content):
    label = Gtk.Label(label=name, height_request=60, width_request=160)
    drag = Gtk.DragSource(actions=Gdk.DragAction.COPY, content=content)
    label.add_controller(drag)
    return label


def main(app):
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    bytes_of = lambda mime, text: Gdk.ContentProvider.new_for_bytes(mime, GLib.Bytes.new(text.encode()))  # noqa: E731
    files = Gdk.FileList.new_from_list([Gio.File.new_for_path(p) for p in sys.argv[1:]])
    html = [bytes_of("text/html", "<b>bold</b> words"), Gdk.ContentProvider.new_for_value("bold words")]
    box.append(source("File", Gdk.ContentProvider.new_for_value(files)))
    box.append(source("Text", Gdk.ContentProvider.new_union(html)))
    box.append(source("Link", Gdk.ContentProvider.new_for_value("https://dropped.example/")))
    box.append(source("Other", bytes_of("application/x-unknown", "?")))
    window = Gtk.Window(application=app, child=box, decorated=False, resizable=False)
    window.present()


app = Gtk.Application(application_id="org.example.Dragged", flags=Gio.ApplicationFlags.NON_UNIQUE)
app.connect("activate", main)
app.run([])
