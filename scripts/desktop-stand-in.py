"""Stands in for a Linux desktop on the D-Bus session bus: the tray, the file dialog, the
service for global shortcuts and the one for screenshots. packaged-app-check.mjs sends a
command per line and gets one line of JSON back.
python3 desktop-stand-in.py <folder for saved files> <picture for screenshots>
"""
import json
import shutil
import sys
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib

folder, picture = Path(sys.argv[1]), Path(sys.argv[2])
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
state = {"items": [], "shortcut": None}
PORTAL = "/org/freedesktop/portal/desktop"
OPTIONS = '<arg type="a{sv}" direction="in"/><arg type="o" direction="out"/>'
INTERFACES = f"""<node>
<interface name="org.kde.StatusNotifierWatcher">
  <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
  <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
  <signal name="StatusNotifierHostRegistered"/>
</interface>
<interface name="org.freedesktop.host.portal.Registry">
  <method name="Register"><arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/></method>
</interface>
<interface name="org.freedesktop.portal.FileChooser">
  <method name="SaveFile"><arg type="s" direction="in"/><arg type="s" direction="in"/>{OPTIONS}</method>
  <property name="version" type="u" access="read"/>
</interface>
<interface name="org.freedesktop.portal.Screenshot">
  <method name="Screenshot"><arg type="s" direction="in"/>{OPTIONS}</method>
  <property name="version" type="u" access="read"/>
</interface>
<interface name="org.freedesktop.portal.GlobalShortcuts">
  <method name="CreateSession">{OPTIONS}</method>
  <method name="BindShortcuts"><arg type="o" direction="in"/><arg type="a(sa{{sv}})" direction="in"/>
    <arg type="s" direction="in"/>{OPTIONS}</method>
  <signal name="Activated"><arg type="o"/><arg type="s"/><arg type="t"/><arg type="a{{sv}}"/></signal>
  <property name="version" type="u" access="read"/>
</interface>
</node>"""


def answer(sender, options, results):
    """The answer of a portal comes as a signal at an object that the app knows before."""
    name = sender[1:].replace(".", "_")
    request = f"{PORTAL}/request/{name}/{options['handle_token']}"
    response = GLib.Variant("(ua{sv})", (0, results))
    GLib.idle_add(
        lambda: bus.emit_signal(sender, request, "org.freedesktop.portal.Request", "Response", response) and False
    )
    return GLib.Variant("(o)", (request,))


def called(_bus, sender, _path, _interface, method, parameters, invocation):
    arguments = parameters.unpack()
    options = arguments[-1] if arguments else None
    reply = None
    if method == "RegisterStatusNotifierItem":
        state["items"].append(sender)
    elif method == "SaveFile":
        uri = (folder / options["current_name"]).as_uri()
        reply = answer(sender, options, {"uris": GLib.Variant("as", [uri])})
    elif method == "Screenshot":
        shot = folder / "Screenshot.png"
        shutil.copyfile(picture, shot)
        reply = answer(sender, options, {"uri": GLib.Variant("s", shot.as_uri())})
    elif method == "CreateSession":
        name = sender[1:].replace(".", "_")
        session = f"{PORTAL}/session/{name}/{options['session_handle_token']}"
        reply = answer(sender, options, {"session_handle": GLib.Variant("s", session)})
    elif method == "BindShortcuts":
        session, [(shortcut, wishes)] = arguments[:2]
        state["shortcut"] = (session, shortcut, wishes["preferred_trigger"])
        shown = {"trigger_description": GLib.Variant("s", wishes["preferred_trigger"])}
        reply = answer(sender, options, {"shortcuts": GLib.Variant("a(sa{sv})", [(shortcut, shown)])})
    invocation.return_value(reply)


def value(_bus, _sender, _path, _interface, name):
    return GLib.Variant("b", True) if name == "IsStatusNotifierHostRegistered" else GLib.Variant("u", 2)


def ask(path, interface, method, arguments=None):
    """Calls the tray icon of the app, the last one that registered."""
    reply = bus.call_sync(state["items"][-1], path, interface, method, arguments, None, Gio.DBusCallFlags.NONE, 5000)
    return reply.unpack()


def menu():
    layout = ask("/MenuBar", "com.canonical.dbusmenu", "GetLayout", GLib.Variant("(iias)", (0, -1, [])))
    return [(item[0], item[1]["label"]) for item in layout[1][2]]


def command(line):
    words = line.split(maxsplit=1)
    if words[0] == "tray":
        if not state["items"]:
            return None
        about = ask("/StatusNotifierItem", "org.freedesktop.DBus.Properties", "GetAll", GLib.Variant("(s)", ("org.kde.StatusNotifierItem",)))[0]
        width, height, pixels = about["IconPixmap"][0]
        return {
            "title": about["Title"],
            "tooltip": about["ToolTip"][3],
            "icon": [width, height, len(pixels)],
            "menu": [label for _, label in menu()],
        }
    if words[0] == "click":
        return ask("/StatusNotifierItem", "org.kde.StatusNotifierItem", "Activate", GLib.Variant("(ii)", (0, 0)))
    if words[0] == "menu":
        item = next(number for number, label in menu() if label == words[1])
        event = GLib.Variant("(isvu)", (item, "clicked", GLib.Variant("s", ""), 0))
        return ask("/MenuBar", "com.canonical.dbusmenu", "Event", event)
    if words[0] == "shortcut":
        return state["shortcut"] and state["shortcut"][2]
    if words[0] == "press":
        session, shortcut, _ = state["shortcut"]
        pressed = GLib.Variant("(osta{sv})", (session, shortcut, 0, {}))
        return bus.emit_signal(None, PORTAL, "org.freedesktop.portal.GlobalShortcuts", "Activated", pressed)
    raise ValueError(line)


def typed(_channel, _condition):
    line = sys.stdin.readline()
    if not line:
        loop.quit()
        return False
    try:
        result = {"value": command(line.strip())}
    except (GLib.Error, KeyError, StopIteration, TypeError) as error:
        result = {"error": repr(error)}
    print(json.dumps(result), flush=True)
    return True


for interface in Gio.DBusNodeInfo.new_for_xml(INTERFACES).interfaces:
    path = "/StatusNotifierWatcher" if interface.name.startswith("org.kde") else PORTAL
    bus.register_object(path, interface, called, value, None)
for name in ["org.kde.StatusNotifierWatcher", "org.freedesktop.portal.Desktop"]:
    Gio.bus_own_name_on_connection(bus, name, Gio.BusNameOwnerFlags.NONE, None, None)
GLib.io_add_watch(sys.stdin, GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP, typed)
loop = GLib.MainLoop()
loop.run()
