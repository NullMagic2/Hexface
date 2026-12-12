#!/usr/bin/env python3
"""Module: hexface.tests.appfinder
Purpose: Check AF01–AF24 against real binaries in an isolated session.
Created: 2026-12-12
Architecture: Fresh Xvfb, session bus, XDG directories and temporary installation.
Only independently observed X windows and bus replies qualify service requests.
"""
import contextlib
import json
import os
from pathlib import Path
import struct
import subprocess as sp
import sys
import tempfile
import time

NAME = "org.xfce.Appfinder"
OBJECT = "/org/xfce/Appfinder"
FINDER = Path(sys.argv[1]).resolve()
SESSION = Path(sys.argv[2]).resolve()


def run(*args, ok=True, **kwargs):
    result = sp.run(args, capture_output=True, text=True, timeout=12, **kwargs)
    assert (result.returncode == 0) == ok, (args, result.returncode, result.stdout, result.stderr)
    return result.stdout if ok else result.stderr


def wait_for(check, *children):
    deadline = time.monotonic() + 10
    while True:
        value = check()
        if value:
            return value
        for child in children:
            assert child.poll() is None, (child.args, child.returncode)
        if time.monotonic() >= deadline:
            raise AssertionError((check, run("xwininfo", "-root", "-tree")))
        time.sleep(.025)


@contextlib.contextmanager
def own(*args, **kwargs):
    child = sp.Popen(args, **kwargs)
    try:
        yield child
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=3)
            except sp.TimeoutExpired:
                child.kill()
                child.wait()


def call(member, *params, ok=True, path=OBJECT, service=NAME):
    return run("gdbus", "call", "--session", "--dest", service,
               "--object-path", path, "--method", service + "." + member, *params, ok=ok)


def owner():
    return "true" in call("NameHasOwner", NAME, path="/org/freedesktop/DBus",
                          service="org.freedesktop.DBus")


def policy(key, value):
    run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/" + key,
        "-n", "-t", "bool", "-s", str(value).lower())


def windows():
    # A window can disappear between XQueryTree and the title lookup.
    for _ in range(5):
        result = sp.run(["xwininfo", "-root", "-children"], capture_output=True, text=True, timeout=5)
        if result.returncode == 0:
            break
        assert "Bad Window" in result.stderr or "Bad Drawable" in result.stderr, result.stderr
        time.sleep(0.025)
    assert result.returncode == 0, result.stderr
    lines = result.stdout.splitlines()
    return {line.split()[0]: line for line in lines
            if '"Applications — ' in line or '"Run Program — ' in line}


def count(n, *children):
    wait_for(lambda: len(windows()) == n, *children)
    return windows()


def inspect_mode(pid, state, compact):
    def current():
        if not state.exists():
            return False
        snapshot = json.loads(state.read_text())
        ds = snapshot["dialogs"]
        return ds[0] if snapshot["pid"] == pid.pid and len(ds) == 1 else False
    dialog = wait_for(current, pid)
    controls = {w["name"] for w in dialog["widgets"]}
    assert ("run-command" in controls) == compact and ("application-search" in controls) != compact, controls
    xid = hex(dialog["id"])
    title = run("xwininfo", "-id", xid)
    assert ('"Run Program' if compact else '"Applications') in title and "IsViewable" in title, title
    return xid


def private():
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["XDG_RUNTIME_DIR"] == str(root / "runtime")
    assert os.environ["DISPLAY"].startswith(":") and "DBUS_SESSION_BUS_ADDRESS" in os.environ
    prefix = root / "test prefix"
    config = root / "config" / "scales.json"
    status = root / "status.json"
    env = dict(os.environ, PATH=str(prefix / "bin") + ":/usr/bin:/bin")
    run(SESSION, "--install", "--prefix", prefix, "--config", config)
    assert not owner()
    run(FINDER, "--quit", ok=False)
    run(FINDER, "--daemon", "--disable-server")
    assert not owner()
    for i, name in enumerate(("xfce4-appfinder", "xfrun4")):
        for exe in (name, prefix / "bin" / name):
            with own(exe, "--disable-server", "--status-file", status, "--duration", "12", env=env) as child:
                xid = inspect_mode(child, status, bool(i))
                assert not owner()
                run("xdotool", "windowfocus", "--sync", xid, "key", "Escape")
                assert child.wait(timeout=5) == 0
                count(0)
    print("AF01: installed aliases, PATH and absolute paths in a spaced prefix", flush=True)
    offline = dict(env)
    for k in ["DISPLAY", "DBUS_SESSION_BUS_ADDRESS"]:
        offline.pop(k)
    assert "hex-appfinder" in run(FINDER, "--version", env=offline)
    assert "--toggle-window" in run(FINDER, "--help", env=offline)
    run(FINDER, "-Vq", env=offline)
    run(FINDER, "--bad-option", ok=False, env=offline)
    run(FINDER, "--duration", "bad", ok=False)
    run(FINDER, "-q", ok=False, env=offline)
    with own(SESSION, "--collapsed", "--status-file", status, "--duration", "12",
             env={**env, "DBUS_SESSION_BUS_ADDRESS": "unix:path=" + str(root / "missing")}) as child:
        xid = inspect_mode(child, status, True)
        run("xdotool", "windowfocus", "--sync", xid, "key", "Escape")
        assert child.wait(timeout=5) == 0
    print("AF02: option precedence, status codes and no-bus fallback", flush=True)
    with own(FINDER, "--daemon", "--duration", "80", "--status-file", status) as daemon:
        wait_for(owner, daemon)
        xml = run("gdbus", "introspect", "--session", "--dest", NAME, "--object-path", OBJECT, "--xml")
        assert all(s in xml for s in ["OpenWindow", "ToggleWindow", "Quit"])
        count(0, daemon)
        assert "InvalidArgs" in run("dbus-send", "--session", "--print-reply", "--dest=" + NAME,
            OBJECT, NAME + ".OpenWindow", "string:bad", ok=False)
        assert "UnknownMethod" in call("Missing", ok=False)
        assert "UnknownObject" in call("OpenWindow", "true", "bad", path=OBJECT + "/wrong", ok=False)
        count(0, daemon)
        call("OpenWindow", "false", "af01_TEST_TIME42")
        xid = inspect_mode(daemon, status, True)
        assert "af01_TEST_TIME42" in run("xprop", "-id", xid, "_NET_STARTUP_ID")
        assert xid in count(1, daemon)
        run(FINDER, "--replace", env={k: v for k, v in env.items() if k != "DISPLAY"})
        run(FINDER, "--daemon")
        assert xid in count(1, daemon)
        call("ToggleWindow", "true", "")
        count(0, daemon)
        run(FINDER, "--toggle-window", env={**env, "DESKTOP_STARTUP_ID": "client_TIME99"})
        xid = inspect_mode(daemon, status, False)
        assert "client_TIME99" in run("xprop", "-id", xid, "_NET_STARTUP_ID")
        print("AF03: typed calls, errors, startup context and replies", flush=True)
        with own(FINDER, "-ct", "--disable-server", "--duration", "2") as other:
            count(2, daemon, other)
            assert other.wait(timeout=6) == 0
            count(1, daemon)
        run(FINDER, "-t")
        count(0, daemon)
        assert owner()
        for enabled, single in [(True, False), (False, True), (False, False), (True, True)]:
            # A disabled idle daemon must exit. Set policy with a window open.
            run(FINDER, "-c")
            policy("enable-service", enabled)
            policy("single-window", single)
            run(FINDER)
            if enabled and single:
                assert len(count(1, daemon)) == 1
                run(FINDER, "-t")
            else:
                run(FINDER, "-t")
                wait_for(lambda: len(json.loads(status.read_text())["dialogs"]) == 3, daemon)
                policy("enable-service", True)
                for win in count(3, daemon):
                    run("xdotool", "windowfocus", "--sync", win, "key", "Escape")
            count(0, daemon)
        print("AF05: all service and single-window combinations", flush=True)
        run(FINDER)
        run(FINDER, "-qt")
        assert daemon.wait(timeout=6) == 0
        wait_for(lambda: not owner())
        count(0)
    with own(FINDER, "--duration", "20") as first, own(FINDER, "--duration", "20") as second:
        wait_for(lambda: first.poll() is not None or second.poll() is not None)
        loser, winner = (first, second) if first.poll() is not None else (second, first)
        assert loser.returncode == 0 and winner.poll() is None
        count(1, winner)
        run(FINDER, "--quit")
        assert winner.wait(timeout=6) == 0
    wait_for(lambda: not owner())
    print("AF04: simultaneous election, forwarding, standalone and restart", flush=True)
    with own(FINDER, "--daemon", "--duration", "20") as child:
        wait_for(owner, child)
        for _ in range(2):
            run(FINDER, "-t")
            count(1, child)
            run(FINDER, "-t")
            count(0, child)
        policy("enable-service", False)
        assert child.wait(timeout=6) == 0
    wait_for(lambda: not owner())
    with own(FINDER, "-c", "--duration", "20") as child:
        xid = next(iter(count(1, child)))
        run("xdotool", "windowfocus", "--sync", xid, "key", "Escape")
        assert child.wait(timeout=6) == 0
        assert not owner()
    # Exercise a disconnect without terminating the surrounding session bus.
    with own("dbus-daemon", "--session", "--nofork", "--print-address=1",
             stdout=sp.PIPE, text=True) as bus:
        address = bus.stdout.readline().strip()
        assert address.startswith("unix:")
        with own(FINDER, "--duration", "20", env={**env, "DBUS_SESSION_BUS_ADDRESS": address}) as child:
            count(1, child)
            bus.terminate()
            bus.wait(timeout=3)
            assert child.wait(timeout=6) == 1
            count(0)
    run(SESSION, "--uninstall", "--prefix", prefix, "--config", config)
    print("AF06: hidden startup, repeated reopen, quit and service retirement", flush=True)


def catalog():
    policy("single-click-execute", True)
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["XDG_RUNTIME_DIR"] == str(root / "runtime")
    assert os.environ["DISPLAY"].startswith(":") and "DBUS_SESSION_BUS_ADDRESS" in os.environ
    os.environ.update(XDG_DATA_DIRS=str(root / "system"), XDG_CONFIG_DIRS=str(root / "settings"))
    status = root / "finder.json"
    data = root / "data/applications"
    menu = root / "config/menus/xfce-applications.menu"
    system = root / "system/applications"
    home = root / "config/xfce4/appfinder"
    cache = root / "cache/xfce4/appfinder"
    for path in (data, menu.parent, system, home, cache):
        path.mkdir(parents=True)
    launch = root / "launched"

    def entry(key, title, groups, extra="", directory=data, command="/bin/true"):
        path = directory / (key + ".desktop")
        text = (f"[Desktop Entry]\nType=Application\nName={title}\nCategories={groups};\n"
                f"Exec={command}\n{extra}\n")
        tmp = path.with_suffix(".tmp")
        tmp.write_text(text)
        tmp.replace(path)

    def menus(second="Tools"):
        menu.write_text(f"""<Menu><Name>Root</Name><DefaultAppDirs/>
          <Layout><Menuname>Books</Menuname></Layout>
          <Menu><Name>{second}</Name><Include><Category>Utility</Category></Include></Menu>
          <Menu><Name>Empty</Name><Include><Category>Games</Category></Include></Menu>
          <Menu><Name>Books</Name><Menu><Name>Nested</Name>
          <Include><Category>Office</Category></Include></Menu></Menu></Menu>""")

    menus()
    entry("shared", "System", "Office", directory=system)
    entry("shared", "Reader", "Office;Utility", "OnlyShowIn=XFCE;", command="/bin/true %f")
    entry("copy", "Reader", "Office")
    entry("tool", "Tool", "Utility", command="/usr/bin/touch " + str(launch))
    entry("masked", "Masked", "Office", directory=system)
    (data / "masked.desktop").write_text("[Desktop Entry]\nHidden=true\n")
    for key, value in enumerate(["NotShowIn=XFCE;", "OnlyShowIn=GNOME;", "TryExec=/missing-program", "NoDisplay=true"]):
        entry(str(key), "Invisible", "Utility", value)
    (home / "bookmarks").write_text("shared.desktop\nmissing.desktop\n")
    (cache / "history").write_text("/bin/true\necho hello\necho hello\n")
    policy("hide-category-pane", False)
    policy("remember-category", True)
    policy("single-window", False)

    def dialogs():
        return json.loads(status.read_text())["dialogs"] if status.exists() else []

    def rows(prefix="result"):
        if not dialogs():
            return []
        items = [w for w in dialogs()[0]["widgets"] if w["name"].startswith("finder-" + prefix + "-") and w["visible"]]
        return sorted(items, key=lambda w: int(w["name"].rsplit("-", 1)[1]))

    def labels(prefix="result"):
        return [w["text"].split("\n")[0] for w in rows(prefix)]

    def expect(*titles):
        try:
            wait_for(lambda: labels() == list(titles), child)
        except AssertionError:
            print("Expected", titles, "got", labels(), labels("category"), flush=True)
            raise

    def click(text, prefix="category"):
        button = next(w for w in rows(prefix) if w["text"].removeprefix("✓ ") == text)
        x, y, width, height = button["bounds"]
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "mousemove", "--window", xid,
            str(x + width // 2), str(y + height // 2), "click", "1")

    def last():
        return run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/last/category").strip()

    with own(FINDER, "--duration", "90", "--status-file", status) as child:
        expect("Reader", "Reader", "Tool")
        print("AF07: environment, overrides and nested pools", flush=True)
        assert labels("category") == ["✓ All Applications (3)", "Bookmarks (1)", "Commands History (1)",
                                      "Books (2)", "Tools (2)"], labels("category")
        assert any(w["name"] == "finder-divider" and not w["access"]["focusable"] for w in dialogs()[0]["widgets"])
        click("Bookmarks (1)")
        expect("Reader")
        click("Commands History (1)")
        expect("echo hello")
        click("Books (2)")
        expect("Reader", "Reader")
        assert last() == "Books"
        run(FINDER)
        wait_for(lambda: len(dialogs()) == 2 and any(w["text"] == "✓ Books (2)" for w in dialogs()[1]["widgets"]), child)
        run("xdotool", "windowfocus", "--sync", str(dialogs()[1]["id"]), "key", "Escape")
        wait_for(lambda: len(dialogs()) == 1, child)
        print("AF11: special rows, category sorting, command deduplication and counts", flush=True)
        entry("shared", "Reader", "Utility")
        expect("Reader")
        assert "Tools (2)" in labels("category")
        print("AF08: shared ID loses just one membership", flush=True)
        run(FINDER, "--quit")
        assert child.wait(timeout=6) == 0

    status.unlink()
    with own(FINDER, "--duration", "90", "--status-file", status) as child:
        expect("Reader")
        assert "✓ Books (1)" in labels("category")
        click("Tools (2)")
        expect("Reader", "Tool")
        menus("Renamed")
        expect("Reader", "Reader", "Tool")
        policy("remember-category", False)
        time.sleep(1.3)
        click("Books (1)")
        expect("Reader")
        assert last() == "Tools"
        policy("hide-category-pane", True)
        expect("Reader", "Reader", "Tool")
        assert not rows("category")
        print("AF12: restore, rename, disabled persistence and pane hiding", flush=True)
        run(FINDER, "--quit")
        assert child.wait(timeout=6) == 0

    status.unlink()
    with own(FINDER, "--duration", "90", "--status-file", status) as child:
        expect("Reader", "Reader", "Tool")
        run(FINDER)
        wait_for(lambda: len(dialogs()) == 2, child)
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "type", "tool")
        expect("Tool")
        second = str(dialogs()[1]["id"])
        run("xdotool", "windowfocus", "--sync", second, "key", "Escape")
        wait_for(lambda: len(dialogs()) == 1, child)
        entry("tool", "A Tool", "Office", command="/usr/bin/touch " + str(launch))
        expect("A Tool")
        print("AF09: shared collector, independent query and consumer retirement", flush=True)
        click("A Tool", "result")
        wait_for(launch.exists, child)
        launch.unlink()
        # Keep the focused desktop ID when it moves to the other end of the list.
        entry("tool", "Z Tool", "Utility", command="/usr/bin/touch " + str(launch))
        expect("Z Tool")
        assert rows()[0]["access"]["focused"], (dialogs()[0]["focus_owner"], rows())
        entry("tool", "A Tool", "Office", "Hidden=true", command="/usr/bin/touch " + str(launch))
        if labels() == ["Z Tool"]:
            click("Z Tool", "result")
        expect()
        assert not launch.exists()
        entry("tool", "Tool Again", "Utility")
        expect("Tool Again")
        (data / "tool.desktop").unlink()
        expect()
        print("AF10: live search, rename, category move, hide, remove and stale activation", flush=True)
        # History remains selectable even with no application matches.
        run("xdotool", "windowfocus", "--sync", xid, "key", "ctrl+a", "BackSpace")
        policy("hide-category-pane", False)
        menu.write_text("<Menu><Name>None</Name><Include><Category>None</Category></Include></Menu>")
        wait_for(lambda: labels("category") == ["✓ All Applications (0)", "Bookmarks (0)",
                                                "Commands History (2)"], child)
        click("Commands History (2)")
        expect("/bin/true", "echo hello")
        click("echo hello", "result")
        wait_for(lambda: any(w["name"] == "application-search" and w["text"] == "echo hello"
                             for w in dialogs()[0]["widgets"]), child)
        run(FINDER, "--quit")
        assert child.wait(timeout=6) == 0


    # More than three native publication batches. Type before the last row
    # arrives and retire a second live view while the first keeps its query.
    status.unlink()
    menus()
    for i in range(120):
        entry(f"batch-{i}", f"Batch {i:03}", "Office")
    entry("late", "ZZZ Late", "Office")
    with own(FINDER, "--duration", "60", "--status-file", status) as child:
        wait_for(dialogs, child)
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "type", "--delay", "1", "late")
        run(FINDER)
        wait_for(lambda: len(dialogs()) == 2, child)
        run("xdotool", "windowfocus", "--sync", str(dialogs()[1]["id"]), "key", "Escape")
        wait_for(lambda: len(dialogs()) == 1, child)
        expect("ZZZ Late")
        run(FINDER, "--quit")
        assert child.wait(timeout=6) == 0


def search(window_tests=False):
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["XDG_RUNTIME_DIR"] == str(root / "runtime")
    assert os.environ["DISPLAY"].startswith(":") and "DBUS_SESSION_BUS_ADDRESS" in os.environ
    data = root / "data/applications"
    data.mkdir(parents=True)
    status = root / "search.json"
    cache = root / "cache/xfce4/appfinder"
    cache.mkdir(parents=True)
    os.environ.update(XDG_DATA_DIRS=str(root / "system"), XDG_CONFIG_DIRS=str(root / "settings"))
    marker = root / "launched"
    for cmd in ["demoalpha", "demoalpine", "singleton", "invisible"]:
        script = root / cmd
        script.write_text(f"#!/bin/sh\necho {cmd} >> '{marker}'\n")
        script.chmod(0o700)
    os.environ["PATH"] = str(root) + ":" + os.environ["PATH"]
    for name, title, fields in [
            ("demoalpha", "Café Reader", "GenericName=Document Viewer\nKeywords=leaf;paper;"),
            ("demoalpine", "Delta", "Comment=Mountain cabin"),
            ("singleton", "Alpha", "Keywords=reader;"),
            ("invisible", "Hidden", "NoDisplay=true")]:
        (data / (name + ".desktop")).write_text(
            f"[Desktop Entry]\nType=Application\nName={title}\nExec={name} %f ignoretail\n{fields}\n")
    (cache / "history").write_text("demoalpha\ndemoalpha\n")
    usage = cache / "frecency"
    usage.write_text(f"singleton.desktop:8:{int(time.time())}\ninvalid\n")
    policy("sort-by-frecency", False)
    policy("disable-completion", False)

    def dialog():
        return json.loads(status.read_text())["dialogs"][0]

    def widget(name):
        return next(w for w in dialog()["widgets"] if w["name"] == name)

    def text():
        return widget("run-command")["text"]

    def popup():
        return widget("run-command")["popup"]

    def keys(*args):
        run("xdotool", "windowfocus", "--sync", str(dialog()["id"]), "key", *args)

    def type_in(value):
        keys("ctrl+a", "BackSpace")
        if value:
            run("xdotool", "type", "--delay", "6", value)

    def expect(*names, selected=None):
        def check():
            rows = [w for w in dialog()["widgets"] if w["visible"] and w["name"].startswith("finder-result-")]
            rows.sort(key=lambda w: w["bounds"][1])
            return ([w["text"].split("\n")[0] for w in rows] == list(names)
                    and widget("finder-preview")["text"] == (selected or "")
                    and widget("finder-launch")["sensitive"] == bool(selected))
        try:
            wait_for(check, child)
        except AssertionError:
            print("Expected", names, selected, [(w["name"], w["text"], w["visible"], w["bounds"]) for w in dialog()["widgets"] if w["name"].startswith("finder-")], flush=True)
            raise


    if window_tests:
        def find(name):
            return next((w for w in dialog()["widgets"] if w["name"] == name), {})

        def move(name):
            x, y, w, h = widget(name)["bounds"]
            run("xdotool", "mousemove", "--window", str(dialog()["id"]), str(x + w // 2), str(y + h // 2))

        def click(name, n=1):
            move(name)
            run("xdotool", "click", "--repeat", str(n), "1")

        def prop(name):
            return run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/" + name).strip()

        def geometry():
            return dict(line.split("=") for line in run("xdotool", "getwindowgeometry", "--shell", str(dialog()["id"])).splitlines())

        policy("hide-category-pane", False)
        with own(FINDER, "--disable-server", "--duration", "115", "--status-file", status) as child:
            xid = inspect_mode(child, status, False)
            expect("Alpha", "Café Reader", "Delta")
            assert geometry()["X"] == "222" and geometry()["Y"] == "173"
            # The missing-image glyph is red. The application fallback uses blue.
            def fallback_visible():
                image = sp.check_output(["xwd", "-silent", "-id", str(dialog()["id"])], timeout=5)
                h = struct.unpack(">25I", image[: 100])
                x, y, _, _ = widget("finder-result-0")["bounds"]
                start = h[0] + 12 * h[19] + h[12] * y + x * 4
                positions = (start + h[12] * j + 4 * i for i in range(5, 37) for j in range(5, 37))
                return sum(image[k] > image[k + 2] + 45 for k in positions) > 40
            wait_for(fallback_visible, child)
            type_in("sing")
            expect("Alpha", selected="Alpha")
            keys("Up")
            wait_for(lambda: find("run-command").get("text") == "singleton", child)
            keys("Escape")
            wait_for(lambda: not popup(), child)
            keys("Down")
            wait_for(lambda: find("application-search").get("text") == "sing", child)
            click("finder-toggle")
            wait_for(lambda: find("run-command"), child)
            if popup():
                keys("Escape")
                wait_for(lambda: not popup(), child)
            click("finder-toggle")
            wait_for(lambda: find("application-search"), child)
            assert not marker.exists()
            print("AF19: mode toggle, provisional suffix and shared entry", flush=True)
            type_in("")
            expect("Alpha", "Café Reader", "Delta")
            run("xdotool", "windowsize", xid, "686", "460")
            time.sleep(.6)
            assert prop("last/window-width") == "686" and prop("last/window-height") == "460"
            keys("Up")
            wait_for(lambda: find("run-command"), child)
            run("xdotool", "windowsize", xid, "640", "120")
            time.sleep(.4)
            keys("Down")
            wait_for(lambda: find("application-search") and geometry()["HEIGHT"] == "460", child)
            assert geometry()["WIDTH"] == "640"
            type_in("leaf")
            expect("Café Reader", selected="Café Reader")
            keys("ctrl+1")
            policy("generic-names", True)
            wait_for(lambda: find("finder-result-0").get("text", "").startswith("Document View"), child)
            assert widget("finder-preview")["text"] == "Café Reader"
            type_in("")
            wait_for(lambda: find("finder-result-2").get("visible"), child)
            assert widget("finder-result-0")["bounds"][1] == widget("finder-result-1")["bounds"][1]
            keys("ctrl+2")
            policy("generic-names", False)
            expect("Alpha", "Café Reader", "Delta")
            print("AF21: grid, list, generic titles and stable selection", flush=True)
            assert "Mountain cabin" in widget("finder-result-2")["tooltip"]
            assert widget("finder-category-0")["icon"] == 24
            keys("ctrl+plus")
            wait_for(lambda: widget("finder-result-0")["icon"] == 48, child)
            keys("ctrl+0")
            wait_for(lambda: widget("finder-result-0")["icon"] == 32, child)
            print("AF22: item and category icons, tooltips and zoom", flush=True)
            keys("Down")
            wait_for(lambda: dialog()["focus_owner"] == "finder-result-0", child)
            keys("ctrl+n")
            wait_for(lambda: dialog()["focus_owner"] == "finder-result-1", child)
            keys("Left")
            wait_for(lambda: dialog()["focus_owner"] == "finder-category-0", child)
            keys("Right", "ctrl+l")
            wait_for(lambda: dialog()["focus_owner"] == "application-search", child)
            print("AF23: entry, result and category navigation", flush=True)
            click("finder-result-0")
            time.sleep(.5)
            assert not marker.exists()
            click("finder-result-0", 2)
            wait_for(marker.exists, child)
            assert marker.read_text() == "singleton\n"
            marker.unlink()
            policy("single-click-execute", True)
            time.sleep(1.4)
            click("finder-result-1")
            wait_for(marker.exists, child)
            assert marker.read_text() == "demoalpha\n"
            marker.unlink()
            # Independent GTK receiver observes an actual cross-process XDND transfer.
            receipt = root / "drop"
            target = """
import gi,sys
gi.require_version("Gtk","3.0")
from gi.repository import Gtk,Gdk
from pathlib import Path
window=Gtk.Window(title='Finder drop receiver')
window.set_default_size(130,180)
window.move(890,290)
window.drag_dest_set(Gtk.DestDefaults.ALL,[Gtk.TargetEntry.new('text/uri-list',0,0)],Gdk.DragAction.COPY)
def receive(w,context,x,y,data,info,time):
    Path(sys.argv[1]).write_bytes(data.get_data())
    Gtk.drag_finish(context,True,False,time)
window.connect("drag-data-received",receive)
window.show_all()
Gtk.main()
"""
            with own(sys.executable, "-c", target, receipt, env=dict(os.environ, GIO_USE_VFS="local", NO_AT_BRIDGE="1")) as peer:
                wait_for(lambda: "Finder drop receiver" in run("xwininfo", "-root", "-tree"), child, peer)
                def drag(cancel):
                    move("finder-result-0")
                    run("xdotool", "mousedown", "1", "sleep", "0.2", "mousemove_relative", "25", "0",
                        "sleep", "0.65", "mousemove", "937", "340", "sleep", "0.2", "mousemove", "941", "341", "sleep", "0.55")
                    if cancel:
                        run("xdotool", "key", "Escape")
                    run("xdotool", "mouseup", "1")
                    time.sleep(.3)
                drag(True)
                assert not marker.exists() and not receipt.exists()
                drag(False)
                wait_for(receipt.exists, child, peer)
                assert receipt.read_bytes() == ((data / "singleton.desktop").as_uri() + "\r\n").encode()
                assert not marker.exists()
            print("AF24: single and double click, cancelled drag and URI transfer", flush=True)
            x, y, width, _ = widget("finder-category-0")["bounds"]
            run("xdotool", "mousemove", "--window", xid, str(x + width), str(y + 10),
                "mousedown", "1", "sleep", "0.15", "mousemove_relative", "48", "0",
                "sleep", "0.4", "mouseup", "1")
            wait_for(lambda: widget("finder-category-0")["bounds"][2] == width + 48, child)
            assert int(prop("last/pane-position")) == width + 48
            keys("Escape")
            assert child.wait(timeout=5) == 0
        status.unlink()
        policy("close-on-focus-lost", True)
        with own(FINDER, "--disable-server", "--duration", "20", "--status-file", status) as child:
            xid = inspect_mode(child, status, False)
            expect("Alpha", "Café Reader", "Delta")
            assert geometry()["HEIGHT"] == "460" and geometry()["WIDTH"] == "640", geometry()
            assert widget("finder-category-0")["bounds"][2] == width + 48
            keys("ctrl+l", "Up")
            wait_for(lambda: find("run-command"), child)
            type_in("missing-hexface-test-program")
            keys("Return")
            dialogs = lambda: json.loads(status.read_text())["dialogs"]
            wait_for(lambda: len(dialogs()) == 2, child)
            error_id = str(dialogs()[1]["id"])
            run("xdotool", "windowfocus", "--sync", error_id)
            time.sleep(.5)
            assert len(dialogs()) == 2
            run("xdotool", "key", "Escape", "windowfocus", "--sync", xid)
            wait_for(lambda: len(dialogs()) == 1, child)
            time.sleep(.3)
            run("xdotool", "windowfocus", "1")
            assert child.wait(timeout=4) == 0
        print("AF20: expanded and compact sizes, reopen and focus loss", flush=True)
        return
    with own(FINDER, "--disable-server", "--duration", "60", "--status-file", status) as child:
        inspect_mode(child, status, False)
        expect("Alpha", "Café Reader", "Delta")
        for word, title in [("leaf", "Café Reader"), ("viewer", "Café Reader"), ("mountain", "Delta"),
                            ("singleton", "Alpha"), ("CAFE", "Café Reader")]:
            type_in(word)
            expect(title, selected=title)
        type_in("ignoretail")
        expect()
        print("AF13: folded metadata and field code boundaries", flush=True)
        type_in("CReader")
        expect("Café Reader", selected="Café Reader")
        type_in("[")
        expect()
        print("AF14: split search and malformed input", flush=True)
        type_in("reader")
        expect("Café Reader", "Alpha", selected="Café Reader")
        print("AF15: title hits before metadata and stable ties", flush=True)
        policy("sort-by-frecency", True)
        expect("Alpha", "Café Reader", selected="Alpha")
        keys("Return")
        wait_for(marker.exists, child)
        assert marker.read_text() == "singleton\n"
        wait_for(lambda: "singleton.desktop:9:" in usage.read_text(), child)
        print("AF16: preference, weighted order and successful launch count", flush=True)
        marker.unlink()
        type_in("mountain")
        type_in("")
        type_in("leaf")
        expect("Café Reader", selected="Café Reader")
        (data / "demoalpha.desktop").rename(root / "saved")
        expect()
        (root / "saved").rename(data / "demoalpha.desktop")
        expect("Café Reader", selected="Café Reader")
        type_in("")
        expect("Alpha", "Café Reader", "Delta")
        assert not marker.exists()
        print("AF17: edits during reload, preview, selection and Launch state", flush=True)
        keys("Escape")
        assert child.wait(timeout=5) == 0

    status.unlink()
    with own(FINDER, "--disable-server", "-c", "--duration", "60", "--status-file", status) as child:
        inspect_mode(child, status, True)
        type_in("sing")
        wait_for(lambda: text() == "singleton" and popup(), child)
        xid = str(popup())
        assert "IsViewable" in run("xwininfo", "-id", xid)

        def readable():
            # A mapped popup can still have an unrealized list or black-on-black text.
            dump = sp.check_output(["xwd", "-silent", "-id", xid], timeout=5)
            header = struct.unpack(">25I", dump[:100])
            assert header[11] == 32
            start = header[0] + 12 * header[19]
            points = [dump[start + y * header[12] + x * 4]
                      for y in range(3, min(36, header[5] - 2))
                      for x in range(4, min(125, header[4] - 2))]
            return sum(c < 100 for c in points) > 25 and sum(c > 215 for c in points) > len(points) // 2

        wait_for(readable, child)
        keys("Escape")
        wait_for(lambda: not popup() and "IsUnMapped" in run("xwininfo", "-id", xid), child)
        type_in("demo")
        wait_for(lambda: text() == "demoalp" and popup(), child)
        keys("Tab")
        wait_for(lambda: not popup() and dialog()["focus_owner"] == "run-command", child)
        assert not marker.exists()
        type_in("invis")
        time.sleep(.5)
        assert text() == "invis" and not popup()
        type_in("demo")
        wait_for(popup, child)
        keys("Down", "Return")
        wait_for(lambda: text() in ("demoalpha", "demoalpine") and not popup(), child)
        assert not marker.exists()
        type_in("demo")
        wait_for(popup, child)
        run("xdotool", "mousemove", "--window", str(popup()), "15", "12", "click", "1")
        wait_for(lambda: text() in ("demoalpha", "demoalpine") and not popup(), child)
        assert not marker.exists()
        for keyboard in (True, False):
            type_in("sing")
            wait_for(popup, child)
            if keyboard:
                keys("Down", "ctrl+Return")
            else:
                run("xdotool", "keydown", "Control_L", "mousemove", "--window", str(popup()),
                    "15", "12", "click", "1", "keyup", "Control_L")
            wait_for(lambda: marker.exists() and marker.read_text() == "singleton\n", child)
            if keyboard:
                marker.unlink()
        policy("disable-completion", True)
        time.sleep(1.4)
        type_in("demo")
        wait_for(lambda: text() == "demoalp", child)
        time.sleep(.5)
        assert not popup() and marker.read_text() == "singleton\n"
        print("AF18: inline and popup matches, Tab, Escape, Ctrl-selection and popup policy", flush=True)


def main():
    with tempfile.TemporaryDirectory(prefix="hexface-af-") as path:
        home = Path(path)
        env = {"HOME": path, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "XDG_CURRENT_DESKTOP": "XFCE",
             "DBUS_SYSTEM_BUS_ADDRESS": "unix:path=" + str(home / "no-system-bus")}
        for key, folder in [("CONFIG_HOME", "config"), ("DATA_HOME", "data"), ("STATE_HOME", "state"),
                           ("CACHE_HOME", "cache"), ("RUNTIME_DIR", "runtime")]:
            (home / folder).mkdir(mode=0o700)
            env["XDG_" + key] = str(home / folder)
        sp.run(["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                sys.executable, Path(__file__).resolve(), FINDER, SESSION, "--private", *sys.argv[3:]], env=env, check=True, timeout=130)


if __name__ == "__main__":
    if sys.argv[3:] == ["--private", "--search"]:
        search()
    elif sys.argv[3:] == ["--private", "--windows"]:
        search(True)
    elif sys.argv[3:] == ["--private", "--catalog"]:
        catalog()
    elif sys.argv[3:] == ["--private"]:
        private()
    else:
        assert sys.argv[3:] in ([], ["--catalog"], ["--search"], ["--windows"])
        main()
