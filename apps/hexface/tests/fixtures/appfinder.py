#!/usr/bin/env python3
"""Module: hexface.tests.appfinder
Purpose: Check X11 finder contracts through AF47 against real binaries in an isolated session.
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
        wait_for(lambda: "IsViewable" in run("xwininfo", "-id", xid, "-stats"), child)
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
        button = next(w for w in rows(prefix) if w["text"] == text)
        x, y, width, height = button["bounds"]
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "mousemove", "--window", xid,
            str(x + width // 2), str(y + height // 2), "click", "1")

    def last():
        return run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/last/category").strip()

    with own(FINDER, "--duration", "90", "--status-file", status) as child:
        expect("Reader", "Reader", "Tool")
        print("AF07: environment, overrides and nested pools", flush=True)
        assert labels("category") == ["All Applications (3)", "Bookmarks (1)", "Commands History (1)",
                                      "Books (2)", "Tools (2)"], labels("category")
        assert [w["text"] for w in rows("category") if w["access"]["selected"]] == ["All Applications (3)"]
        assert any(w["name"] == "finder-divider" and not w["access"]["focusable"] for w in dialogs()[0]["widgets"])
        click("Bookmarks (1)")
        expect("Reader")
        click("Commands History (1)")
        expect("echo hello")
        click("Books (2)")
        expect("Reader", "Reader")
        assert last() == "Books"
        run(FINDER)
        wait_for(lambda: len(dialogs()) == 2 and any(w["text"] == "Books (2)" and w["access"]["selected"] for w in dialogs()[1]["widgets"]), child)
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
        assert [w["text"] for w in rows("category") if w["access"]["selected"]] == ["Books (1)"]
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
        count(0, child)
        policy("single-click-execute", False)
        run(FINDER)
        expect("A Tool", "Reader", "Reader")
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "type", "tool")
        expect("A Tool")
        click("A Tool", "result")
        # Keep the focused desktop ID when it moves to the other end of the list.
        entry("tool", "Z Tool", "Utility", command="/usr/bin/touch " + str(launch))
        expect("Z Tool")
        assert rows()[0]["access"]["focused"], (dialogs()[0]["focus_owner"], rows())
        entry("tool", "A Tool", "Office", "Hidden=true", command="/usr/bin/touch " + str(launch))
        if labels() == ["Z Tool"]:
            click("Z Tool", "result")
            run("xdotool", "key", "Return")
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
        wait_for(lambda: labels("category") == ["All Applications (0)", "Bookmarks (0)",
                                                "Commands History (2)"], child)
        click("Commands History (2)")
        expect("/bin/true", "echo hello")
        click("echo hello", "result")
        wait_for(lambda: any(w["name"] == "finder-preview" and w["text"] == "echo hello"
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
            run("xdotool", "type", "--delay", "0", value)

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

        def move_cell(i):
            grid = widget("finder-grid")
            left, top = grid["bounds"][:2]
            x, y, w, h = grid["cells"][i]
            run("xdotool", "mousemove", "--window", str(dialog()["id"]),
                str(left + x + w // 2), str(top + y + h // 2))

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
            expanded_height = geometry()["HEIGHT"]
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
            x, y, width, height = widget("application-search")["bounds"]
            run("xdotool", "mousemove", "--window", xid, str(x + width - 14), str(y + height // 2), "click", "1")
            wait_for(lambda: find("application-search").get("text") == "", child)
            type_in("sing")
            expect("Alpha", selected="Alpha")
            keys("Up")
            wait_for(lambda: find("run-command").get("text") == "singleton" and popup(), child)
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
            wait_for(lambda: geometry()["HEIGHT"] == expanded_height, child)
            run("xdotool", "windowsize", "--sync", xid, "686", "460")

            def saved_size(width):
                values = run("xfconf-query", "-c", "xfce4-appfinder", "-lv").splitlines()
                saved = dict(v.split(None, 1) for v in values if len(v.split(None, 1)) == 2)
                return saved.get("/last/window-width") == width and saved.get("/last/window-height") == "460"

            wait_for(lambda: saved_size("686"), child)
            keys("Up")
            wait_for(lambda: find("run-command"), child)
            run("xdotool", "windowsize", "--sync", xid, "640", "120")
            wait_for(lambda: saved_size("640"), child)
            keys("Down")
            wait_for(lambda: find("application-search") and geometry()["HEIGHT"] == "460", child)
            assert geometry()["WIDTH"] == "640"
            type_in("leaf")
            expect("Café Reader", selected="Café Reader")
            keys("ctrl+1")
            policy("generic-names", True)
            wait_for(lambda: find("finder-grid").get("titles") == ["Document Viewer"], child)
            assert widget("finder-grid")["selection"] == [0]
            assert widget("finder-preview")["text"] == "Café Reader"
            type_in("")
            wait_for(lambda: len(find("finder-grid").get("cells", [])) == 3, child)
            cells = widget("finder-grid")["cells"]
            assert cells[0][1] == cells[1][1] and cells[0][0] < cells[1][0], cells
            move_cell(1)
            run("xdotool", "click", "1")
            wait_for(lambda: widget("finder-grid")["selection"] == [1]
                     and widget("finder-preview")["text"] == "Café Reader", child)
            keys("Right")
            wait_for(lambda: widget("finder-grid")["selection"] == [2], child)
            run("xdotool", "windowsize", "--sync", xid, "510", "460")
            wait_for(lambda: widget("finder-grid")["cells"][-1][1] > cells[0][1], child)
            assert widget("finder-grid")["selection"] == [2]
            run("xdotool", "windowsize", "--sync", xid, "640", "460")
            wait_for(lambda: widget("finder-grid")["cells"][-1][1] == cells[0][1], child)
            keys("ctrl+l", "ctrl+2")
            policy("generic-names", False)
            expect("Alpha", "Café Reader", "Delta", selected="Delta")
            type_in("leaf")
            expect("Café Reader", selected="Café Reader")
            type_in("")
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
            policy("single-click-execute", True)
            time.sleep(1.4)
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
                def drag(cancel, grid=False):
                    if grid:
                        move_cell(0)
                    else:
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
                receipt.unlink()
                keys("ctrl+l", "ctrl+1")
                wait_for(lambda: len(find("finder-grid").get("cells", [])) == 3, child)
                drag(False, grid=True)
                wait_for(receipt.exists, child, peer)
                assert receipt.read_bytes() == ((data / "singleton.desktop").as_uri() + "\r\n").encode()
                assert not marker.exists()
                keys("ctrl+l", "ctrl+2")
                wait_for(lambda: find("finder-result-0").get("visible"), child)
            x, y, width, _ = widget("finder-category-0")["bounds"]
            run("xdotool", "mousemove", "--window", xid, str(x + width), str(y + 10),
                "mousedown", "1", "sleep", "0.15", "mousemove_relative", "48", "0",
                "sleep", "0.4", "mouseup", "1")
            wait_for(lambda: widget("finder-category-0")["bounds"][2] == width + 48, child)
            wait_for(lambda: int(prop("last/pane-position")) == width + 48, child)
            keys("Escape")
            assert child.wait(timeout=6) == 0
        # Each successful activation closes its window. Start with the intended
        # click policy already loaded, independently of the completed drag.
        for single, index, clicks, expected in [(True, 1, 1, "demoalpha"), (False, 0, 2, "singleton")]:
            policy("single-click-execute", single)
            status.unlink()
            with own(FINDER, "--disable-server", "--duration", "20", "--status-file", status) as child:
                inspect_mode(child, status, False)
                expect("Alpha", "Café Reader", "Delta")
                click(f"finder-result-{index}", clicks)
                assert child.wait(timeout=6) == 0
                wait_for(marker.exists)
                assert marker.read_text() == expected + "\n"
                marker.unlink()
        print("AF24: single and double click, cancelled drag and URI transfer", flush=True)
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
        assert child.wait(timeout=5) == 0
        wait_for(marker.exists)
        assert marker.read_text() == "singleton\n"
        assert "singleton.desktop:9:" in usage.read_text()
        print("AF16: preference, weighted order and successful launch count", flush=True)
        marker.unlink()
    status.unlink()
    with own(FINDER, "--disable-server", "--duration", "60", "--status-file", status) as child:
        inspect_mode(child, status, False)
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

        def dismissed():
            if popup():
                return False
            # A native Menu can release its X window entirely on popdown.
            info = sp.run(["xwininfo", "-id", xid], capture_output=True, text=True, timeout=5)
            return "IsUnMapped" in info.stdout or "No such window" in info.stderr

        wait_for(dismissed, child)
        type_in("demo")
        wait_for(lambda: text() == "demoalp" and popup(), child)
        keys("Tab")
        wait_for(lambda: not popup() and dialog()["focus_owner"] == "run-command", child)
        assert not marker.exists()
        type_in("invis")
        time.sleep(.5)
        wait_for(lambda: text() == "invis" and not popup(), child)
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
        keys("Escape")
        assert child.wait(timeout=5) == 0
    for keyboard in (True, False):
        status.unlink()
        with own(FINDER, "--disable-server", "-c", "--duration", "20", "--status-file", status) as child:
            inspect_mode(child, status, True)
            type_in("sing")
            wait_for(popup, child)
            if keyboard:
                keys("Down", "ctrl+Return")
            else:
                run("xdotool", "keydown", "Control_L", "mousemove", "--window", str(popup()),
                    "15", "12", "click", "1", "keyup", "Control_L")
            assert child.wait(timeout=5) == 0
            wait_for(lambda: marker.exists() and marker.read_text() == "singleton\n")
            if keyboard:
                marker.unlink()
    policy("disable-completion", True)
    status.unlink()
    with own(FINDER, "--disable-server", "-c", "--duration", "20", "--status-file", status) as child:
        inspect_mode(child, status, True)
        time.sleep(1.4)
        type_in("demo")
        wait_for(lambda: text() == "demoalp", child)
        time.sleep(.5)
        assert not popup() and marker.read_text() == "singleton\n"
        print("AF18: inline and popup matches, Tab, Escape, Ctrl-selection and popup policy", flush=True)


def launch():
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["DISPLAY"].startswith(":")
    data = root / "data/applications"
    cache = root / "cache/xfce4/appfinder"
    cwd = root / "working directory"
    for path in (data, cache, cwd):
        path.mkdir(parents=True)
    status = root / "launch.json"
    log = root / "launches"
    os.environ.update(XDG_DATA_DIRS=str(root / "system"), XDG_CONFIG_DIRS=str(root / "settings"),
                      PATH=str(root) + ":" + os.environ["PATH"], AF_TEXT="two words", AF_VALUE="parent")
    policy("hide-category-pane", False)
    policy("single-click-execute", True)
    policy("disable-completion", True)
    recorder = root / "record args"
    recorder.write_text("""#!/usr/bin/python3
import json,os,sys
keys = ['DISPLAY','DESKTOP_STARTUP_ID','__NV_PRIME_RENDER_OFFLOAD','__GLX_VENDOR_LIBRARY_NAME',
        '__VK_LAYER_NV_optimus','TERMINAL_TEST','AF_VALUE','EMPTY']
with open(os.environ['HOME']+'/launches','a') as f:
    print(json.dumps(dict(argv=sys.argv[1:],cwd=os.getcwd(),**{k:os.getenv(k) for k in keys})),file=f)
""")
    recorder.chmod(0o700)
    (root / "record").symlink_to(recorder)
    terminal = root / "xdg-terminal-exec"
    terminal.write_text('#!/bin/sh\nexport TERMINAL_TEST=1\nexec "$@"\n')
    terminal.chmod(0o700)
    history = cache / "history"
    history.write_text("record saved\n")
    desktop = data / "a test example.desktop"
    entry = f"""[Desktop Entry]
Type=Application
Name=Test App
Exec="{recorder}" main "two words" %c %i %k %% %U
Icon=utilities-terminal
Terminal=true
Path={cwd}
PrefersNonDefaultGPU=true
StartupNotify=true
Actions=First;Second;

[Desktop Action First]
Name=Open First
Exec=record first %f

[Desktop Action Second]
Name=Open Second
Exec=record second %c
"""
    desktop.write_text(entry)
    other = data / "other.desktop"
    other.write_text("[Desktop Entry]\nType=Application\nName=Test App\nExec=record wrong\n")

    def dialogs():
        return json.loads(status.read_text())["dialogs"] if status.exists() else []

    def widget(name):
        return next((w for w in dialogs()[0]["widgets"] if w["name"] == name and w["visible"]), {}) if dialogs() else {}

    def keys(*args):
        run("xdotool", "windowfocus", "--sync", str(dialogs()[0]["id"]), "key", *args)

    def type_in(value):
        keys("ctrl+l", "BackSpace")
        run("xdotool", "type", "--delay", "0", value)
        # The X event queue can outlive xdotool. Submit only after the
        # finder has consumed the complete query, even on slower builds.
        wait_for(lambda: any(widget(name).get("text") == value
                             for name in ("application-search", "run-command")), daemon)

    def click(name, button="1"):
        x, y, w, h = wait_for(lambda: widget(name).get("bounds"), daemon)
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "mousemove", "--window", xid,
            str(x + w // 2), str(y + h // 2), "click", button)

    def menu():
        click("finder-result-0", "3")
        def popup():
            for line in run("xwininfo", "-root", "-children").splitlines():
                if '(has no name): ("hextk-desktop-session"' in line:
                    xid = line.split()[0]
                    # A tooltip is also an override-redirect popup. Only the menu
                    # has a child event window for each of the seven menu items.
                    details = sp.run(["xwininfo", "-id", xid, "-tree", "-stats"],
                                     capture_output=True, text=True, timeout=5)
                    if "IsViewable" in details.stdout and "7 children:" in details.stdout:
                        return xid
        return wait_for(popup, daemon)

    def choose(xid, index, size=7):
        dims = dict(line.split("=") for line in run("xdotool", "getwindowgeometry", "--shell", xid).splitlines())
        y = int(dims["HEIGHT"]) * (2 * index + 1) // (size * 2)
        run("xdotool", "mousemove", "--window", xid, "24", str(y), "sleep", "0.5", "click", "1")
        time.sleep(.6)

    def record(expected):
        wait_for(lambda: log.exists() and log.stat().st_size, daemon)
        time.sleep(.2)
        lines = log.read_text().splitlines()
        assert len(lines) == 1, lines
        item = json.loads(lines[0])
        assert item["argv"] == expected, item
        log.unlink()
        return item

    def error():
        wait_for(lambda: len(dialogs()) == 2, daemon)
        assert not log.exists()
        run("xdotool", "windowfocus", "--sync", str(dialogs()[1]["id"]), "key", "Escape")
        wait_for(lambda: len(dialogs()) == 1, daemon)
        assert widget("finder-preview")["text"] == "Launch failed"

    def show(compact, startup=""):
        count(0, daemon)
        wait_for(lambda: not dialogs(), daemon)
        run(FINDER, *(["-c"] if compact else []), env=dict(os.environ, DESKTOP_STARTUP_ID=startup))
        inspect_mode(daemon, status, compact)
        if not compact:
            wait_for(lambda: widget("finder-result-0"), daemon)

    with own(FINDER, "--daemon", "--status-file", status, "--duration", "110",
             env=dict(os.environ, DESKTOP_STARTUP_ID="STALE_TIME1")) as daemon:
        wait_for(owner, daemon)
        show(False, "main_TIME2")
        keys("Return")
        type_in("record unmatched")
        keys("Return")
        time.sleep(.4)
        assert not log.exists() and not widget("finder-launch")["sensitive"]
        # Two launchers with the same title must retain distinct identities.
        type_in("Test App")
        wait_for(lambda: widget("finder-preview").get("text") == "Test App", daemon)
        time.sleep(.5)
        choose(menu(), 0)
        args = ["main", "two words", "Test App", "--icon", "utilities-terminal", desktop.as_uri(), "%"]
        item = record(args)
        assert len(dialogs()) == 1 and item["cwd"] == str(cwd) and item["TERMINAL_TEST"] == "1", item
        assert item["DESKTOP_STARTUP_ID"] == "main_TIME2" and item["DISPLAY"] == os.environ["DISPLAY"], item
        assert (item["__NV_PRIME_RENDER_OFFLOAD"], item["__GLX_VENDOR_LIBRARY_NAME"],
                item["__VK_LAYER_NV_optimus"]) == ("1", "nvidia", "NVIDIA_only")
        choose(menu(), 1)
        first = record(["first"])
        choose(menu(), 2)
        second = record(["second", "Test App"])
        assert first["DESKTOP_STARTUP_ID"].startswith("hex-appfinder-")
        assert first["DESKTOP_STARTUP_ID"] != second["DESKTOP_STARTUP_ID"]
        popup = menu()
        desktop.write_text(entry.replace("Actions=First;Second;", "Actions=First;"))
        choose(popup, 2)
        error()
        print("AF27: two named actions and removal during menu selection", flush=True)
        desktop.write_text(entry)
        time.sleep(1.3)
        popup = menu()
        desktop.unlink()
        choose(popup, 0)
        time.sleep(.5)
        assert not log.exists()
        wait_for(lambda: "other.desktop" in widget("finder-result-0").get("tooltip", ""), daemon)
        assert not widget("finder-launch")["sensitive"]
        keys("Return")
        time.sleep(.4)
        assert not log.exists()
        desktop.write_text(entry)
        wait_for(lambda: str(desktop) in widget("finder-result-0").get("tooltip", ""), daemon)
        type_in("record args")
        wait_for(lambda: widget("finder-launch").get("sensitive") and not widget("finder-result-1"), daemon)
        time.sleep(.6)
        run("xdotool", "mousemove", "--window", str(widget("finder-launch")["event_window"]["id"]), "10", "10", "sleep", "0.2", "click", "1")
        record(args)
        count(0, daemon)
        # A bus-capable entry without Exec must never run the namesake.
        desktop.write_text("[Desktop Entry]\nType=Application\nName=Test App\nDBusActivatable=true\n")
        show(False)
        wait_for(lambda: str(desktop) in widget("finder-result-0").get("tooltip", ""), daemon)
        click("finder-result-0")
        error()
        keys("Escape")
        count(0, daemon)
        print("AF26: exact ID, field codes, terminal, cwd, startup notification and GPU", flush=True)
        show(False)
        click("finder-category-2")
        wait_for(lambda: widget("finder-result-0").get("text") == "record saved", daemon)
        click("finder-result-0")
        saved = record(["saved"])
        assert saved["__GLX_VENDOR_LIBRARY_NAME"] is None and saved["DESKTOP_STARTUP_ID"] is None
        print("AF25: empty, unselected, selected, Launch button and history activation", flush=True)
        show(True, "old_TIME3")
        keys("Return")
        type_in("record 'unfinished")
        keys("Return")
        error()
        type_in("missing-hexface-command")
        wait_for(lambda: not widget("finder-preview").get("visible"), daemon)
        keys("Return")
        error()
        run(FINDER, "-c", env=dict(os.environ, DESKTOP_STARTUP_ID="retry_TIME4"))
        text = """AF_VALUE='a b=c' EMPTY= record "two words" "$AF_TEXT" '$AF_TEXT' "" a=b"""
        type_in(text)
        wait_for(lambda: widget("run-command").get("text") == text, daemon)
        keys("Return")
        item = record(["two words", "two words", "$AF_TEXT", "", "a=b"])
        assert item["AF_VALUE"] == "a b=c" and item["EMPTY"] == "" and item["DESKTOP_STARTUP_ID"] == "retry_TIME4"
        assert history.read_text().splitlines() == [text, "record saved"]
        print("AF28: literal arguments, variable substitution, assignments and malformed quotes", flush=True)
        show(True, "unused_TIME5")
        run(FINDER, "-c", env=dict(os.environ, DESKTOP_STARTUP_ID=""))
        history.rename(root / "old-history")
        history.mkdir()
        type_in("record after")
        wait_for(lambda: widget("run-command").get("text") == "record after" and widget("finder-launch")["sensitive"], daemon)
        keys("Return")
        item = record(["after"])
        assert item["AF_VALUE"] == "parent" and item["DESKTOP_STARTUP_ID"] is None
        count(0, daemon)
        print("AF29: inline failure, edit, retry, dismissal, context launch and unwritable history", flush=True)
        # Share the session bus while using a second private X server.
        with own("Xvfb", "-displayfd", "1", "-screen", "0", "800x600x24", "-nolisten", "tcp",
                 stdout=sp.PIPE, text=True) as server:
            display = ":" + server.stdout.readline().strip()
            assert display != os.environ["DISPLAY"] and display[1:].isdigit()
            env = dict(os.environ, DESKTOP_STARTUP_ID="remote_TIME6")
            remote = root / "remote.json"
            with own(FINDER, "--display", display, "-c", "--status-file", remote, env=env) as client:
                def window():
                    ds = json.loads(remote.read_text())["dialogs"] if remote.exists() else []
                    return ds and str(ds[0]["id"])
                xid = wait_for(window, client, daemon)
                env["DISPLAY"] = display
                run("xdotool", "windowfocus", "--sync", xid, "type", "record remote", env=env)
                run("xdotool", "key", "Return", env=env)
                item = record(["remote"])
                assert item["DISPLAY"] == display and item["DESKTOP_STARTUP_ID"] == "remote_TIME6", item
                assert client.wait(timeout=5) == 0
        run(FINDER, "--display", display, "-c", ok=False)
        count(0, daemon)
        show(True, "back_TIME7")
        type_in('record back "$DISPLAY" "$DESKTOP_STARTUP_ID"')
        keys("Return")
        item = record(["back", os.environ["DISPLAY"], "back_TIME7"])
        assert item["DISPLAY"] == os.environ["DISPLAY"] and item["DESKTOP_STARTUP_ID"] == "back_TIME7"
        run(FINDER, "-q")
        assert daemon.wait(timeout=6) == 0
        print("AF30: replaced and empty startup IDs, two displays and removed display", flush=True)


def storage():
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["DISPLAY"].startswith(":")
    os.environ.update(XDG_DATA_DIRS=str(root / "system"), XDG_CONFIG_DIRS=str(root / "settings"))
    cache = root / "cache/xfce4/appfinder"
    marks = root / "config/xfce4/appfinder/bookmarks"
    history, usage = cache / "history", cache / "frecency"
    local = root / "data/applications"
    system = root / "system/applications"
    status = root / "storage.json"
    for path in (cache, marks.parent, local, system):
        path.mkdir(parents=True)
    for key, value in [("hide-category-pane", False), ("single-window", False),
                       ("single-click-execute", True), ("disable-completion", True)]:
        policy(key, value)
    history.write_bytes(b"old command\nold command\nbad\xffrecord\nbad\0line\n")
    usage.write_bytes(b"other.desktop:8:10\nbad\xffline\n")
    app = system / "sample's app.desktop"
    user = local / app.name
    original = "[Desktop Entry]\nType=Application\nName=Sample\nExec=/usr/bin/touch " + str(root / "started") + "\n"
    app.write_text(original)
    marks.write_text("missing.desktop\n")
    # The editor intentionally has no shell. Record its exact arguments and
    # write only our user override, even when passed the system URI.
    editor = root / "exo-desktop-item-edit"
    editor.write_text(f"""#!/usr/bin/python3
from pathlib import Path
import sys,json
Path({str(root / 'edited')!r}).write_text(json.dumps(sys.argv[1:]))
Path({str(user)!r}).write_text({original.replace('Sample','Custom')!r})
""")
    editor.chmod(0o700)

    @contextlib.contextmanager
    def service():
        status.unlink(missing_ok=True)
        # Exclude installed desktop editors from this test's search path.
        env = dict(os.environ, PATH=str(root))
        with own(FINDER, "--daemon", "--status-file", status, "--duration", "150", env=env) as daemon:
            wait_for(owner, daemon)
            yield daemon
            run(FINDER, "-q")
            assert daemon.wait(timeout=6) == 0

    def dialogs():
        return json.loads(status.read_text())["dialogs"] if status.exists() else []

    def widget(name, index=0):
        ds = dialogs()
        return next((w for w in ds[index]["widgets"] if w["name"] == "finder-" + name
                     and w["visible"]), {}) if len(ds) > index else {}

    def expect(*labels, index=0):
        def visible():
            ds = dialogs()
            if len(ds) <= index:
                return False
            rows = [w for w in ds[index]["widgets"] if w["name"].startswith("finder-result-") and w["visible"]]
            return sorted(w["text"] for w in rows) == sorted(labels)
        wait_for(visible, daemon)

    def show(compact=False):
        before = len(dialogs())
        run(FINDER, *(["-c"] if compact else []))
        wait_for(lambda: len(dialogs()) == before + 1 and widget("launch", before), daemon)
        if not compact:
            wait_for(lambda: widget("category-2", before), daemon)
        return str(dialogs()[before]["id"])

    def key(keysym, index=0):
        xid = str(dialogs()[index]["id"])
        run("xdotool", "windowraise", xid, "windowfocus", "--sync", xid, "key", keysym)

    def click(name, index=0, button="1"):
        w = wait_for(lambda: widget(name, index), daemon)
        assert w["sensitive"], (name, w)
        xid = str(dialogs()[index]["id"])
        event = str(w["event_window"]["id"])
        run("xdotool", "windowraise", xid, "windowfocus", "--sync", xid,
            "mousemove", "--window", event, "10", "10", "sleep", "0.15", "click", button)

    def action(n, index=0):
        click("result-0", index, "3")
        def popup():
            for line in run("xwininfo", "-root", "-children").splitlines():
                if '(has no name): ("hextk-desktop-session"' in line:
                    candidate = line.split()[0]
                    details = sp.run(["xwininfo", "-id", candidate, "-tree", "-stats"],
                                     capture_output=True, text=True, timeout=5)
                    if "IsViewable" in details.stdout and "5 children:" in details.stdout:
                        return candidate
        menu = wait_for(popup, daemon)
        dims = dict(line.split("=") for line in run("xdotool", "getwindowgeometry", "--shell", menu).splitlines())
        y = int(dims["HEIGHT"]) * (2 * n + 1) // 10
        run("xdotool", "mousemove", "--window", menu, "24", str(y), "sleep", "0.55", "click", "1")

    def confirm(accept=True):
        wait_for(lambda: widget("confirm", 1), daemon)
        click("confirm" if accept else "cancel", 1)
        wait_for(lambda: not widget("confirm", 1), daemon)

    def error():
        wait_for(lambda: len(dialogs()) == 2 and dialogs()[1]["title"] == "Desktop action", daemon)
        key("Escape", 1)
        wait_for(lambda: len(dialogs()) == 1, daemon)

    def submit(text):
        xid = show(True)
        run("xdotool", "windowfocus", "--sync", xid, "type", "--delay", "0", text)
        wait_for(lambda: any(w["name"] == "run-command" and w["text"] == text for w in dialogs()[0]["widgets"]), daemon)
        key("Return")

    def closed():
        wait_for(lambda: not dialogs(), daemon)

    def category(label):
        wait_for(lambda: widget("category-1").get("text", "").endswith(label), daemon)

    # Store only original successful input. Read a damaged file line by line.
    text = "true 'two words'"
    (root / "true").symlink_to("/bin/true")
    with service() as daemon:
        for _ in range(2):
            submit(text)
            closed()
        submit("missing-command")
        error()
        key("Escape")
        closed()
        policy("save-history", False)
        submit("true private")
        closed()
        assert history.read_text().splitlines() == [text, "old command"]
        assert history.stat().st_mode & 0o077 == 0
        policy("save-history", True)
        for field, kind, value in [("pattern", "string", "true no-save"), ("command", "string", "true"), ("save", "bool", "false")]:
            run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/actions/action-7/" + field,
                "-n", "-t", kind, "-s", value)
        run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/actions", "-n", "-a", "-t", "int", "-s", "7")

    with service() as daemon:
        submit("true no-save")
        closed()
        assert history.read_text().splitlines() == [text, "old command"]
        show()
        expect("Sample")
        click("category-2")
        expect(text, "old command")
        print("AF31: duplicate, damaged, failed and unsaved commands across restart", flush=True)
        tmp = cache / "tmp"
        tmp.write_text("external\n")
        tmp.replace(history)
        expect("external")
        history.unlink()
        expect()
        history.write_text("keep\n")
        expect("keep")
        click("clear-history")
        confirm(False)
        assert history.read_text() == "keep\n"
        click("clear-history")
        wait_for(lambda: widget("confirm", 1), daemon)
        tmp.write_text("replacement\n")
        tmp.replace(history)
        confirm()
        error()
        expect("replacement")
        click("clear-history")
        confirm()
        wait_for(lambda: not history.exists(), daemon)
        expect()
        assert usage.read_bytes() == b"other.desktop:8:10\nbad\xffline\n"
        assert marks.read_text() == "missing.desktop\n" and app.read_text() == original
        click("category-0")
        expect("Sample")
        show()
        expect("Sample", index=1)
        click("category-1", 1)
        expect(index=1)
        action(1)
        expect("Sample", index=1)
        assert set(marks.read_text().splitlines()) == {"missing.desktop", app.name}
        action(1, 1)
        expect(index=1)
        assert marks.read_text() == "missing.desktop\n"
        marks.write_text((app.name + "\n") * 2)
        expect("Sample", index=1)
        saved = root / "saved"
        app.rename(saved)
        expect(index=1)
        assert not widget("launch", 1)["sensitive"]
        saved.rename(app)
        expect("Sample", index=1)
        key("Escape", 1)
        wait_for(lambda: len(dialogs()) == 1, daemon)

    with service() as daemon:
        show()
        expect("Sample")
        assert widget("category-2")["text"].endswith("(0)") and not history.exists()
        print("AF32: live replace/delete, cancel, stale confirmation and isolated clear", flush=True)
        category("Bookmarks (1)")
        marks.chmod(0o400)
        action(1)
        error()
        category("Bookmarks (1)")
        marks.chmod(0o600)
        action(1)
        category("Bookmarks (0)")
        assert marks.read_bytes() == b""
        print("AF33: two-window bookmarks, deleted launcher, restart and rejected write", flush=True)
        click("result-0")
        closed()
        wait_for((root / "started").exists, daemon)
        persisted = usage.read_bytes()
        assert persisted.startswith(b"other.desktop:8:10\nbad\xffline\n")
        assert persisted.splitlines()[-1].startswith((app.name + ":1:").encode())
        app.write_text(original.replace("/usr/bin/touch", "missing"))
        show()
        expect("Sample")
        click("result-0")
        error()
        assert usage.read_bytes() == persisted and not history.exists()
        app.write_text(original)
        key("Escape")
        closed()

    with service() as daemon:
        show()
        expect("Sample")
        action(0)
        wait_for(lambda: (app.name + ":2:").encode() in usage.read_bytes(), daemon)
        usage.chmod(0o400)
        (root / "started").unlink()
        action(0)
        wait_for((root / "started").exists, daemon)
        assert (app.name + ":2:").encode() in usage.read_bytes()
        usage.chmod(0o600)
        print("AF34: successful launch counts survive restart, failed spawn and read-only cache", flush=True)
        action(2)
        expect("Custom")
        argv = json.loads((root / "edited").read_text())
        assert len(argv) == 2 and argv[0].startswith("--xid=0x") and argv[1] == app.as_uri(), argv
        editor.unlink()
        action(2)
        error()
        action(3)
        confirm(False)
        assert user.is_file()
        action(3)
        wait_for(lambda: widget("confirm", 1), daemon)
        tmp = user.with_suffix(".tmp")
        tmp.write_bytes(user.read_bytes())
        tmp.replace(user)
        confirm()
        error()
        assert user.exists() and app.read_text() == original
        action(3)
        confirm()
        expect("Sample")
        assert not user.exists() and app.read_text() == original
        print("AF35: literal URI, missing editor, cancel, replaced override and confirmed revert", flush=True)
        action(4)
        confirm(False)
        assert not user.exists()
        local.chmod(0o500)
        action(4)
        confirm()
        error()
        local.chmod(0o700)
        assert not user.exists()
        action(4)
        confirm()
        expect()
        assert "Hidden=true" in user.read_text() and app.read_text() == original
        user.unlink()
        expect("Sample")
        custom = original.replace("Sample", "Custom") + "Hidden=false\n[Desktop Action X]\nName=Extra\n"
        user.write_text(custom)
        expect("Custom")
        action(4)
        confirm()
        expect()
        assert user.read_text() == custom.replace("Hidden=false", "Hidden=true")
        user.write_text(custom)
        expect("Custom")
        assert app.read_text() == original
        print("AF36: cancel, unwritable storage, hide and restore system and local entries", flush=True)


def actions():
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and os.environ["DISPLAY"].startswith(":")
    os.environ.update(PATH=str(root) + ":" + os.environ["PATH"], XDG_DATA_DIRS=str(root / "system"))
    (root / "data/applications").mkdir()
    status, log = root / "actions.json", root / "args"
    history = root / "cache/xfce4/appfinder/history"
    policy("disable-completion", True)
    for name in ("record", "exo-open"):
        script = root / name
        script.write_text(f"""#!/usr/bin/python3
import json, sys
from pathlib import Path
Path({str(log)!r}).write_text(json.dumps(sys.argv[1:]))
""")
        script.chmod(0o700)

    def conf(key, *args):
        return run("xfconf-query", "-c", "xfce4-appfinder", "-p", "/" + key, *args).strip()

    def put(key, kind, value):
        conf(key, "-n", "-t", kind, "-s", value)

    def dialogs():
        return json.loads(status.read_text())["dialogs"] if status.exists() else []

    def widget(key, index=1):
        ds = dialogs()
        return next((w for w in ds[index]["widgets"] if w["name"] == "finder-" + key), {}) if len(ds) > index else {}

    def key(sym, i=0):
        xid = str(dialogs()[i]["id"])
        run("xdotool", "windowraise", xid, "windowfocus", "--sync", xid, "key", sym)

    def click(name, i=1, sensitive=True):
        w = wait_for(lambda: widget(name, i), daemon)
        assert w["sensitive"] == sensitive and w["visible"], w
        xid = str(dialogs()[i]["id"])
        event = str(w["event_window"]["id"])
        run("xdotool", "windowraise", xid, "windowfocus", "--sync", xid,
            "mousemove", "--window", event, "10", "10", "sleep", "0.15", "click", "1")
        time.sleep(.16)

    def show(compact=False):
        run(FINDER, *(["-c"] if compact else []))
        wait_for(lambda: widget("launch", 0), daemon)

    def submit(text, expected=None, expanded=False):
        log.unlink(missing_ok=True)
        show(not expanded)
        xid = str(dialogs()[0]["id"])
        run("xdotool", "windowfocus", "--sync", xid, "type", "--delay", "4", text)
        wait_for(lambda: any(w["name"] in ("run-command", "application-search") and w["text"] == text for w in dialogs()[0]["widgets"]), daemon)
        if expanded:
            wait_for(lambda: widget("launch", 0)["sensitive"], daemon)
        key("Return")
        if expected is None:
            wait_for(lambda: len(dialogs()) == 2, daemon)
            assert not log.exists()
            key("Escape", 1)
            wait_for(lambda: len(dialogs()) == 1, daemon)
            key("Escape")
        else:
            wait_for(log.exists, daemon)
            assert json.loads(log.read_text()) == expected, (text, log.read_text())
        wait_for(lambda: not dialogs(), daemon)

    def message(part):
        wait_for(lambda: part in (widget("pref-status").get("text") or ""), daemon)

    def fill(name, value):
        w = widget("pref-" + name)
        x, y, width, height = w["bounds"]
        xid = str(dialogs()[1]["id"])
        run("xdotool", "mousemove", "--window", xid, str(x + width // 2), str(y + height // 2),
            "click", "1", "key", "ctrl+a", "type", "--delay", "5", value)

    def prefs():
        click("preferences", 0)
        wait_for(lambda: widget("pref-actions"), daemon)

    with own(FINDER, "--daemon", "--status-file", status, "--duration", "170") as daemon:
        wait_for(owner, daemon)
        submit("https://example.org", ["https://example.org"])
        submit("$ myterm", ["--launch", "TerminalEmulator", "myterm"])
        assert history.read_text().splitlines() == ["$ myterm"]
        assert "/actions" not in run("xfconf-query", "-c", "xfce4-appfinder", "-l")
        for n, pattern, command, regex in [
                (7, "!", "record shorter", False),
                (8, "!x", 'record "%s" "%S" %% %z end%', False),
                (9, r"^(!x|rec) (.*)$", r"record \2 \g<1> \0", True)]:
            path = f"actions/action-{n}/"
            put(path + "pattern", "string", pattern)
            put(path + "command", "string", command)
            put(path + "type", "int", str(int(regex)))
        conf("actions", "-n", "-a", "-t", "int", "-s", "9", "-t", "int", "-s", "7", "-t", "int", "-s", "8")
        time.sleep(1.5)
        submit("!x two words", ["two words", "!x two words", "%", "end%"], True)
        print("AF37: fresh profile, prefix first, longer prefix first", flush=True)
        submit("!x", ["", "!x", "%", "end%"])
        assert history.read_text().splitlines() == ["$ myterm"]
        print("AF38: full text, suffix, percent, unknown and empty substitutions, original history", flush=True)
        submit("rec abc", ["abc", "rec", "rec", "abc"])
        path = "actions/action-9/"
        put(path + "pattern", "string", r"^record (.*)$")
        put(path + "command", "string", r"record \2")
        time.sleep(1.5)
        submit("record badref")
        put(path + "pattern", "string", "(")
        time.sleep(1.5)
        submit("record invalid")
        put(path + "pattern", "string", "^record (.*)$")
        put(path + "command", "string", r"record replaced \1")
        time.sleep(1.5)
        submit("record now", ["replaced", "now"])
        print("AF39: captures, rejected fallback, live cache replacement", flush=True)
        policy("close-on-focus-lost", True)
        show()
        prefs()
        first = dialogs()[1]["id"]
        key("ctrl+comma")
        time.sleep(.5)
        assert len(dialogs()) == 2 and dialogs()[1]["id"] == first
        for parent, child in [("icon-view", "text-beside-icons"), ("hide-category-pane", "category-icon-size"),
                              ("enable-service", "single-window")]:
            before = widget("pref-" + child)["sensitive"]
            click("pref-" + parent)
            wait_for(lambda: widget("pref-" + child)["sensitive"] != before, daemon)
            click("pref-" + parent)
        policy("icon-view", True)
        wait_for(lambda: widget("pref-text-beside-icons")["sensitive"], daemon)
        conf("icon-view", "-r")
        wait_for(lambda: not widget("pref-text-beside-icons")["sensitive"], daemon)
        put("item-icon-size", "uint", "99")
        wait_for(lambda: not widget("pref-item-icon-size")["sensitive"], daemon)
        click("pref-item-icon-size", sensitive=False)
        assert conf("item-icon-size") == "99"
        conf("item-icon-size", "-r")
        wait_for(lambda: widget("pref-item-icon-size")["sensitive"], daemon)
        assert "locked" in widget("pref-generic-names")["text"], widget("pref-generic-names")
        assert not widget("pref-generic-names")["sensitive"]
        click("pref-generic-names", sensitive=False)
        assert conf("generic-names") == "true"
        print("AF41: live changes, resets, invalid range and policy locks", flush=True)
        click("pref-help")
        wait_for(lambda: widget("pref-guide")["visible"], daemon)
        key("Escape", 1)
        wait_for(lambda: len(dialogs()) == 1, daemon)
        wait_for(lambda: int(run("xdotool", "getwindowfocus")) == int(dialogs()[0]["id"]), daemon)
        wait_for(lambda: dialogs()[0]["focus_owner"] == "application-search", daemon)
        time.sleep(.65)
        assert widget("launch", 0)
        print("AF42: singleton, dependent controls, help and focus return", flush=True)
        prefs()
        click("pref-actions")
        time.sleep(.65)
        for n in (1, 2):
            click("pref-new")
            fill("pattern", "test" + str(n))
            fill("command", "record added" + str(n))
            click("pref-save")
            message("Saved action #" + str(n))
        click("pref-history")
        click("pref-type")
        fill("command", "record edited")
        click("pref-save")
        message("Saved action #2")
        assert conf("actions/action-2/type") == "1" and conf("actions/action-2/save") == "true"
        assert conf("actions/action-2/command") == "record edited"
        click("pref-remove")
        assert "2" in conf("actions").splitlines()
        put("actions/action-2/command", "string", "record external")
        message("changed elsewhere")
        assert not widget("pref-remove")["sensitive"]
        click("pref-reload")
        click("pref-remove")
        click("pref-remove")
        message("Actions updated")
        key("Escape", 1)
        wait_for(lambda: len(dialogs()) == 1, daemon)
        prefs()
        click("pref-actions")
        time.sleep(.65)
        assert "2" not in conf("actions").splitlines() and conf("actions/action-1/pattern") == "test1"
        for _ in range(4):
            click("pref-remove")
            click("pref-remove")
            message("Actions updated")
        assert "empty" in conf("actions").lower() or "0" in conf("actions"), conf("actions")
        assert "2" not in conf("actions").splitlines()
        click("pref-reset")
        click("pref-reset")
        message("Actions updated")
        assert "/actions" not in run("xfconf-query", "-c", "xfce4-appfinder", "-l")
        print("AF40: stable IDs, edit, stale confirmation, remove, reopen, empty and restore", flush=True)
        run(FINDER, "-q")
        assert daemon.wait(timeout=6) == 0


def integration():
    root = Path(os.environ["HOME"])
    assert root.name.startswith("hexface-af-") and "DISPLAY" in os.environ
    status = root / "status.json"
    panel_status = root / "panel.json"
    os.environ.update(XDG_DATA_DIRS=str(root / "empty"), XDG_CONFIG_DIRS=str(root / "empty"))
    (root / "empty").mkdir()
    apps = root / "data/applications"
    apps.mkdir()
    icon = root / "bad.png"
    icon.write_bytes(b"invalid png")
    name = "Amber application with an unusually long name that still needs to be accessible"
    (apps / "amber.desktop").write_text(
        f"[Desktop Entry]\nType=Application\nName={name}\nIcon={icon}\nExec=touch {root / 'launched'}\n")
    policy("hide-category-pane", False)

    def dialogs():
        return json.loads(status.read_text())["dialogs"] if status.exists() else []

    def widget(name, i=0):
        ds = dialogs()
        return next((w for w in ds[i]["widgets"] if w["name"] == name and w["visible"]), {}) if len(ds) > i else {}

    def keys(*names, i=0):
        xid = str(dialogs()[i]["id"])
        run("xdotool", "windowraise", xid, "windowfocus", "--sync", xid, "key", *names)

    def popup(label):
        output = run("gdbus", "call", "--session", "--dest", "org.xfce.Panel",
                     "--object-path", "/org/xfce/Panel", "--method", "org.xfce.Panel.PluginEvent",
                     "applicationsmenu", "popup", "<false>")
        assert "true" in output, output

        def menu():
            return json.loads(panel_status.read_text())["components"][0]["applications"]
        wait_for(lambda: menu().get("open"), panel)
        for _ in range(8):
            if menu().get("selected") == label:
                run("xdotool", "key", "Return")
                return
            run("xdotool", "key", "Down")
            time.sleep(.35)
        raise AssertionError(menu())

    with own(FINDER, "--daemon", "--duration", "110", "--status-file", status) as daemon:
        wait_for(owner, daemon)
        run(SESSION, "--applications")
        inspect_mode(daemon, status, False)
        wait_for(lambda: widget("finder-result-0"), daemon)
        keys("ctrl+l")
        run("xdotool", "type", "Am")
        wait_for(lambda: widget("finder-result-0").get("access", {}).get("selected"), daemon)
        row = widget("finder-result-0")
        assert row["access"]["role"] == 31 and row["access"]["accessible_name"] == name, row
        def readable_selection():
            image = sp.check_output(["xwd", "-silent", "-id", str(dialogs()[0]["id"])], timeout=5)
            h = struct.unpack(">25I", image[:100])
            assert h[11] == 32
            x, y, w, height = widget("finder-result-0")["bounds"]
            base = h[0] + 12 * h[19]
            # Exclude the icon, window borders and any clipped end of the row.
            points = [image[base + j * h[12] + i * 4 + 1]
                      for j in range(max(y + 3, 0), min(y + height - 3, h[5]))
                      for i in range(max(x + 56, 0), min(x + w - 4, h[4]))]
            return sum(n < 90 for n in points) > 25 and sum(n > 200 for n in points) > len(points) // 2
        wait_for(readable_selection, daemon)
        assert widget("finder-category-0")["access"]["selected"]
        assert widget("application-search")["access"]["role"] == 77
        keys("ctrl+l")
        run("xdotool", "type", "zz")
        wait_for(lambda: widget("finder-status") and not widget("finder-result-0"), daemon)
        assert dialogs()[0]["focus_owner"] == "application-search"
        keys("ctrl+comma")
        wait_for(lambda: widget("finder-pref-actions", 1), daemon)
        assert widget("finder-pref-actions", 1)["access"]["role"] == 36
        keys("ctrl+n", i=1)
        wait_for(lambda: dialogs()[1]["focus_owner"] == "finder-pref-pattern", daemon)
        run("xdotool", "type", "draft")
        keys("Escape", i=1)
        wait_for(lambda: len(dialogs()) == 1 and dialogs()[0]["focus_owner"] == "application-search", daemon)
        assert "/actions" not in run("xfconf-query", "-c", "xfce4-appfinder", "-l")
        print("AF44: accessible names, roles, selection, empty focus and keyboard-only draft cancellation", flush=True)
        keys("ctrl+l")
        run("xdotool", "type", "Am")
        wait_for(lambda: widget("finder-result-0"), daemon)
        category_id = widget("finder-category-0")["host_window"]
        assert category_id
        run("xfconf-query", "-c", "xsettings", "-p", "/Net/IconThemeName", "-n", "-t", "string", "-s", "HexfaceFixture")
        wait_for(lambda: dialogs()[0].get("finder", {}).get("icon_theme") == "HexfaceFixture", daemon)
        assert widget("finder-category-0")["host_window"] == category_id
        assert widget("finder-result-0")["access"]["accessible_name"] == name
        assert dialogs()[0]["finder"]["working_space"] == "sRGB"
        assert widget("finder-result-0")["icon"] > 0
        print("AF46: malformed icon fallback, live theme replacement and working-space declaration", flush=True)
        keys("Return")
        wait_for(lambda: (root / "launched").exists() and not dialogs(), daemon)
        with own(SESSION, "--panel", "--duration", "65", "--status-file", panel_status) as panel:
            wait_for(lambda: panel_status.exists() and json.loads(panel_status.read_text()).get("components"), panel)
            for compact, label in [(True, "Run Program…"), (False, "Find an application")]:
                popup(label)
                xid = inspect_mode(daemon, status, compact)
                keys("Escape")
                wait_for(lambda: not dialogs(), daemon)
        run(FINDER, "-q")
        assert daemon.wait(timeout=6) == 0
    with own(SESSION, "--collapsed", "--duration", "15", "--status-file", status) as reopened:
        inspect_mode(reopened, status, True)
        run(FINDER, "-q")
        assert reopened.wait(timeout=6) == 0
    print("AF47: panel modes, compatibility CLI, owner launch and restart", flush=True)


def main():
    with tempfile.TemporaryDirectory(prefix="hexface-af-") as path:
        home = Path(path)
        env = {"HOME": path, "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "XDG_CURRENT_DESKTOP": "XFCE",
             "DBUS_SYSTEM_BUS_ADDRESS": "unix:path=" + str(home / "no-system-bus")}
        for key, folder in [("CONFIG_HOME", "config"), ("DATA_HOME", "data"), ("STATE_HOME", "state"),
                           ("CACHE_HOME", "cache"), ("RUNTIME_DIR", "runtime")]:
            (home / folder).mkdir(mode=0o700)
            env["XDG_" + key] = str(home / folder)
        if "--actions" in sys.argv:
            env["XDG_CONFIG_DIRS"] = str(home / "system-config")
            xml = home / "system-config/xfce4/xfconf/xfce-perchannel-xml/xfce4-appfinder.xml"
            xml.parent.mkdir(parents=True)
            xml.write_text('<channel name="xfce4-appfinder" version="1.0"><property name="generic-names" type="bool" value="true" unlocked="root"/></channel>')
        sp.run(["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                sys.executable, Path(__file__).resolve(), FINDER, SESSION, "--private", *sys.argv[3:]], env=env, check=True, timeout=240 if "--storage" in sys.argv or "--actions" in sys.argv else 130)


if __name__ == "__main__":
    if sys.argv[3:] == ["--private", "--search"]:
        search()
    elif sys.argv[3:] == ["--private", "--windows"]:
        search(True)
    elif sys.argv[3:] == ["--private", "--catalog"]:
        catalog()
    elif sys.argv[3:] == ["--private", "--launch"]:
        launch()
    elif sys.argv[3:] == ["--private", "--storage"]:
        storage()
    elif sys.argv[3:] == ["--private", "--actions"]:
        actions()
    elif sys.argv[3:] == ["--private", "--integration"]:
        integration()
    elif sys.argv[3:] == ["--private"]:
        private()
    else:
        assert sys.argv[3:] in ([], ["--catalog"], ["--search"], ["--windows"], ["--launch"], ["--storage"], ["--actions"], ["--integration"])
        main()
