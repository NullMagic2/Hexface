"""Run only inside the private accessibility test bus."""
import time
import gi
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi, Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
bus.call_sync('org.a11y.Bus', '/org/a11y/bus', 'org.freedesktop.DBus.Properties',
              'Set', GLib.Variant('(ssv)', ('org.a11y.Status', 'ScreenReaderEnabled',
                                            GLib.Variant('b', True))), None,
              Gio.DBusCallFlags.NONE, 2000)
Atspi.init()
def walk(item):
    yield item
    for i in range(item.get_child_count()):
        child = item.get_child_at_index(i)
        if child:
            yield from walk(child)
for _ in range(60):
    for item in walk(Atspi.get_desktop(0)):
        if item.get_role() == Atspi.Role.PUSH_BUTTON and item.get_name() == 'Save settings':
            actions = item.get_action_iface()
            for index in range(actions.get_n_actions()):
                if actions.get_action_name(index) in ("click", "press"):
                    assert actions.do_action(index)
                    break
            else:
                raise SystemExit("Button has no click action")
            print('AT-SPI found and activated the live Save settings button')
            raise SystemExit(0)
    time.sleep(.1)
raise SystemExit('Missing Hexface button')
