#!/usr/bin/python3
"""Exercise the browser only inside a disposable display and a temporary home."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time


def wait_for(window, path, condition):
    end = time.monotonic() + 6
    state = {}
    while time.monotonic() < end and window.poll() is None:
        try:
            state = json.loads(path.read_text())
            if condition(state):
                return state
        except (OSError, ValueError, IndexError, KeyError):
            pass
        time.sleep(.05)
    if "dialogs" in state:
        print([(w["name"],w["label"]) for w in state["dialogs"][0]["controls"] if w["name"] in ("editor", "status") or w["name"].startswith(("thunar-","file-","extra-","place-","section-"))],flush=True)
    print(state.get("status"),state.get("icons"),state.get("scale"),state.get("keyboard_focus"),flush=True)
    raise AssertionError((window.poll(), str(state)[:1200]))


def check_x11(window, path, env):
    def widget(state, index):
        return {w["name"]: w for w in state["dialogs"][0]["controls"]}[f"thunar-{index}" if isinstance(index, int) else index]

    def click(index, wanted):
        state = wait_for(window, path, lambda s: wanted in widget(s, 7)["label"])
        x, y, w, h = widget(state, index)["bounds"]
        assert min(w, h) > 0
        sp.check_call(["xdotool", "mousemove", "--window", str(state["dialogs"][0]["id"]),
                       str(x + w // 2), str(y + h // 2), "sleep", "0.1", "click", "1"], env=env)

    def label(state, index):
        return widget(state, index)["label"]

    def control(index):
        state = wait_for(window, path, lambda s: widget(s, index))
        x, y, w, h = widget(state, index)["bounds"]
        xdo("mousemove", "--window", str(state["dialogs"][0]["id"]), str(x+w//2), str(y+h//2),
            "sleep", "0.10", "click", "1")
        time.sleep(.35)

    def xdo(*args):
        sp.check_call(["xdotool", *args], env=env)

    state = wait_for(window, path, lambda s: "Photos" in label(s, 7))
    assert widget(state,7)["bounds"][3] > 50 and widget(state,8)["bounds"][1] == widget(state,7)["bounds"][1]
    # The hierarchy is independent of the logical targets used by both hosts.
    assert any(w["name"]=="thunar-7" and "Photos" in (w["access"]["accessible_name"] or "")
               for w in state["dialogs"][0]["widgets"])
    xdo("windowfocus", str(state["dialogs"][0]["id"]))
    def focused(s):
        return next((w["name"] for w in s["dialogs"][0]["controls"]
                     if (w["label"] or "").startswith("› ")), None)

    xdo("key", "Tab")
    first = focused(wait_for(window, path, focused))
    xdo("key", "Shift+Tab")
    wait_for(window, path, lambda s: focused(s) and focused(s) != first)
    xdo("key", "Home")
    wait_for(window, path, lambda s: focused(s) == first)
    xdo("key", "Escape")
    wait_for(window, path, lambda s: not focused(s))
    click(7, "Photos")
    click(0, "beach.jpg")
    control("view")
    control("view-hidden")
    wait_for(window, path, lambda s: ".hidden" in widget(s, 8)["label"])
    # Exercise one-entry wheel steps in a short Details viewport.
    xid = str(state["dialogs"][0]["id"])
    xdo("key", "ctrl+2")
    xdo("windowsize", xid, "1060", "420")
    state = wait_for(window,path,lambda s: widget(s,"scroll-0-v-thumb"))
    x,y,w,h=widget(state,8)["bounds"]
    xdo("mousemove","--window",str(state["dialogs"][0]["id"]),str(x+w//2),str(y+h//2),"click","5")
    wait_for(window,path,lambda s: ".hidden" in label(s,7))
    xdo("click","4")
    wait_for(window,path,lambda s: "Photos" in label(s,7))
    xdo("windowsize", xid, "1060", "610")
    xdo("key", "ctrl+t")
    wait_for(window, path, lambda s: widget(s, "tab-1"))
    control("view")
    control("view-split")
    wait_for(window, path, lambda s: widget(s, "pane-1"))
    control(7)
    wait_for(window, path, lambda s: "beach.jpg" in label(s, 7) and "Photos" in label(s, "other-0"))
    control("view")
    control("view-split")
    wait_for(window, path, lambda s: "Photos" in label(s, 7))
    control("location")
    xdo("type", "--delay", "55", "Pho")
    wait_for(window, path, lambda s: "Pho" in label(s, "editor"))
    xdo("key", "Tab")
    wait_for(window, path, lambda s: "Photos/" in label(s, "editor"))
    xdo("key", "Escape")
    time.sleep(.35)
    control("search")
    wait_for(window,path,lambda s: widget(s,"editor"))
    xdo("type", "--delay", "55", "beach")
    xdo("key", "Return")
    wait_for(window, path, lambda s: "Photos/beach.jpg" in label(s, 7))
    control("search")
    control("view")
    control("views")
    control("choose-Icons")
    wait_for(window, path, lambda s: "Photos" in label(s, 7) and widget(s, 7)["bounds"][3] > 50)
    control("view")
    control("views")
    control("choose-Compact")
    wait_for(window, path, lambda s: "Photos" in label(s, 7) and widget(s, 7)["bounds"][3] < 50)
    control("view")
    control("views")
    control("choose-Details")
    control("view")
    control("view-columns")
    control("column-Size")
    control("width-plus")
    control("reorder")
    control("done")
    wait_for(window, path, lambda s: widget(s, "sort-0-Kind")["bounds"][0] < widget(s, "sort-0-Size")["bounds"][0])
    control("bookmarks")
    control("add-mark")
    wait_for(window, path, lambda s: widget(s, "extra-2"))
    control("view")
    control("view-tree")
    wait_for(window, path, lambda s: any(w["name"].startswith("extra-") and w["label"] == "−" for w in s["dialogs"][0]["controls"]))
    folder = path.parent / "Local #1"
    control("file")
    control("file-Edit(File)")
    xdo("type", "--delay", "55", "draft.txt")
    xdo("key", "Return")
    wait_for(window, path, lambda s: (folder / "draft.txt").is_file() and "draft.txt" in label(s, 9))
    control("file")
    control("file-Info")
    wait_for(window, path, lambda s: widget(s, "file-Apply"))
    control("file-Dismiss")
    xdo("key", "F2")
    wait_for(window, path, lambda s: widget(s, "editor"))
    xdo("type", "--delay", "55", "revised")
    xdo("key", "Return")
    def revealed(name):
        wait_for(window, path, lambda s: (folder / name).exists() and any(
            name in (w["label"] or "") for w in s["dialogs"][0]["controls"]
            if w["name"].startswith("thunar-")))
    # Wait for each asynchronous reveal before invoking the next action.
    revealed("revised.txt")
    xdo("key", "ctrl+z")
    revealed("draft.txt")
    xdo("key", "ctrl+y")
    revealed("revised.txt")
    xdo("key", "ctrl+x")
    wait_for(window, path, lambda s: any("Cut · revised.txt" in (w["label"] or "") for w in s["dialogs"][0]["controls"]))
    xdo("key","Home")
    wait_for(window,path,lambda s: "Photos" in label(s,7))
    control(7)
    wait_for(window, path, lambda s: "beach.jpg" in label(s,7))
    xdo("key", "ctrl+v")
    moved = folder / "Photos/revised.txt"
    wait_for(window, path, lambda s: moved.exists() and not (folder / "revised.txt").exists() and "revised.txt" in label(s,8))
    xdo("key", "Shift+Delete")
    wait_for(window, path, lambda s: widget(s,"file-Confirm"))
    control("file-Dismiss")
    assert moved.exists()
    xdo("key", "Delete")
    wait_for(window, path, lambda s: not moved.exists())
    control("file")
    control("file-Bin")
    control("file-Restore(0)")
    wait_for(window, path, lambda s: moved.exists() and "file-Dismiss" in {w["name"] for w in s["dialogs"][0]["controls"]})
    control("file-Dismiss")
    control(0)
    state = wait_for(window, path, lambda s: "Photos" in label(s,7))
    def center(n):
        x,y,w,h=widget(state,n)["bounds"]
        return ["mousemove","--window",str(state["dialogs"][0]["id"]),str(x+w//2),str(y+h//2)]
    xdo(*center(9),"mousedown","1","sleep",".12",*center(7),"sleep",".2","mouseup","1")
    control("file-Drop(Copy)")
    wait_for(window,path,lambda s:(folder/"Photos/item00.png").is_file())
    # Native clipboard handoff to another process on the same private X server.
    xdo("key","Home","key","Down","key","Down")
    xdo("key","ctrl+c")
    time.sleep(.45)
    other=path.parent/"other folder"
    other.mkdir()
    status=path.parent/"second-status"
    peer=sp.Popen([Path(sys.argv[1]).resolve()/"hexface-thunar","--standalone","--duration","16","--status-file",status,other],env=env)
    try:
        remote=wait_for(peer,status,lambda s:widget(s,"file"))
        xdo("windowfocus",str(remote["dialogs"][0]["id"]),"sleep",".18","key","ctrl+v")
        wait_for(peer,status,lambda s:(other/"item00.png").is_file())
        assert (other/"item00.png").read_bytes()==(folder/"item00.png").read_bytes()
    finally:
        peer.terminate()
        peer.wait(timeout=3)
    xdo("windowfocus",str(state["dialogs"][0]["id"]))
    control("file")
    control("detach")
    wait_for(window, path, lambda s: len(s["dialogs"]) == 2)


def check_chrome(window, path, env):
    """Click the actual controls. Exercise real keyboard and transfer ownership."""
    dialog=0
    def entries(s):
        return {w["name"]: w for w in s["dialogs"][dialog]["controls"]}

    def until(condition):
        return entries(wait_for(window, path, lambda s: condition(entries(s))))

    def has(name):
        return until(lambda controls: name in controls)[name]

    def title(controls, name):
        return controls[name]["label"] or ""

    def run(*args):
        sp.check_call(["xdotool", *map(str, args)], env=env)
        time.sleep(.22)

    def center(name):
        x, y, w, h = has(name)["bounds"]
        return x+w//2, y+h//2

    def click(name, mouse=1):
        run("mousemove", "--window", xid, *center(name), "sleep", ".08", "click", mouse)

    def drag(name, destination):
        run("mousemove", "--window", xid, *center(name), "sleep", ".08", "mousedown", "1",
            "sleep", ".12", "mousemove", "--window", xid, *destination, "sleep", ".15", "mouseup", "1")

    state = wait_for(window, path, lambda s: "Photos" in title(entries(s), "thunar-7"))
    xid=str(state["dialogs"][0]["id"])
    run("windowfocus", xid)
    def switch(title_prefix):
        nonlocal dialog, xid
        state=wait_for(window,path,lambda s:any(v["title"].startswith(title_prefix) for v in s["dialogs"]))
        dialog=next(i for i,d in enumerate(state["dialogs"]) if d["title"].startswith(title_prefix))
        xid=str(state["dialogs"][dialog]["id"])
        run("windowfocus",xid)

    if "--address" in sys.argv or "--chrome" in sys.argv:
        location = has("location")
        original = location["label"]
        x, y, w, h = location["bounds"]
        row = y + h // 2
        def select(start, end):
            run("mousemove", "--window", xid, start, row, "mousedown", 1,
                "sleep", ".12", "mousemove", "--window", xid, end, row,
                "sleep", ".12", "mouseup", 1)
        select(x + w - 6, x + 3)
        until(lambda c: "editor" in c and "⟦" in title(c, "editor"))
        from PIL import ImageGrab
        # A selected model range is useless if the entry paints it white on white.
        screen = ImageGrab.grab(xdisplay=env["DISPLAY"])
        selected = screen.crop((x, y, x + w, y + h))
        assert sum(n for n, (r, g, b) in selected.getcolors(w * h) if b > r + 80) > 100
        run("key", "ctrl+c")
        run("key", "Delete")
        until(lambda c: title(c, "editor") == "│")
        run("key", "ctrl+v")
        until(lambda c: title(c, "editor") == original + "│")
        run("key", "Escape")
        click("location")
        until(lambda c: title(c, "editor") == "⟦" + original + "│")
        click("editor")
        until(lambda c: title(c, "editor") == original + "│")
        select(x + 3, x + 64)
        until(lambda c: "⟧" in title(c, "editor"))
        run("key", "ctrl+x")
        until(lambda c: "/tmp/" not in title(c, "editor"))
        run("key", "ctrl+v")
        run("key", "End")
        until(lambda c: title(c, "editor") == original + "│")
        run("key", "Escape")
        has("location")
        print("Address bar first drag, click, partial cut and clipboard paste passed")
        if "--address" in sys.argv:
            return
    if "--locale" in sys.argv:
        c = entries(state)
        for name, expected in zip(("file","edit","view","go-menu","bookmarks","help"),
                                  ("Arquivo","Editar","Ver","Ir","Favoritos","Ajuda")):
            assert title(c,name)==expected, (name,title(c,name))
        assert c["home"]["tooltip"]=="Pasta pessoal"
        assert "Locais" in title(c,"section-places")
        assert "Dispositivos" in title(c,"section-devices")
        assert "Rede" in title(c,"section-network")
        until(lambda c:"Espaço livre" in title(c,"status") and "12 arquivos" in title(c,"status"))
        # A device-like link must leave the browser available for Tab traversal.
        click("thunar-9")
        until(lambda c:"item01 — Arquivo não compatível." in title(c, "status"))
        run("key", "Tab")
        until(lambda c:"thunar-7" in c and any(title(c,k).startswith("› ") for k in c))
        run("key", "Escape")
        run("key","alt+a")
        until(lambda c:"Nova aba" in title(c,"new-tab"))
        run("key","Escape")
        run("key","ctrl+2")
        until(lambda c:"Nome" in title(c,"sort-0-Name") and "Pasta"==title(c,"thunar-7-Kind")
              and "/" in title(c,"thunar-7-Modified"))
        click("file")
        click("file-Preferences")
        until(lambda c:"binárias" in title(c,"pref-binary"))
        click("pref-binary")
        click("file-Dismiss")
        until(lambda c:any(" "+unit in title(c,"status") for unit in ("MB","GB","TB","PB")))
        def edge(name, right):
            x,y,w,h=has(name)["bounds"]
            run("mousemove","--window",xid,x+(w-3 if right else 2),y+h//2,"click",1)
        edge("thunar-2", False)
        until(lambda c:title(c,"location").rstrip("/")==str(path.parent))
        edge("thunar-0", True)
        until(lambda c:"Photos" in title(c,"thunar-7"))
        edge("thunar-1", False)
        until(lambda c:title(c,"location").rstrip("/")==str(path.parent))
        click("thunar-0")
        until(lambda c:"Photos" in title(c,"thunar-7"))
        edge("home", True)
        until(lambda c:title(c,"location").rstrip("/")==str(path.parent))
        edge("search", True)
        has("editor")
        run("key","Escape")
        click("window-maximize")
        has("window-restore")
        click("window-restore")
        has("window-maximize")
        click("window-minimize")
        until(lambda c:"thunar-7" not in c)
        click("window-minimize")
        has("thunar-7")
        click("window-close")
        assert window.wait(timeout=8)==0
        print("Portuguese controls, metadata, units and window actions passed",flush=True)
        return
    if "--input" in sys.argv:
        saved = path.parent / "config/hexface/thunar/interaction.json"
        # A harmless empty executable must prompt once and never run on right-click.
        assert "item01" in title(entries(state),"thunar-9")
        click("thunar-9",3)
        has("file-Open(false)")
        run("key","Escape")
        click("thunar-9")
        has("file-Run")
        click("file-Next")
        has("thunar-7")
        for mode in (1,2,3):
            run("key",f"ctrl+{mode}")
            run("keydown","ctrl","mousemove","--window",xid,*center("thunar-7"),"click",1,"keyup","ctrl")
            until(lambda c:"Photos" in title(c,"thunar-7"))
            click("thunar-7",3)
            has("file-Open(false)")
            run("key","Escape")
            click("thunar-7")
            until(lambda c:"beach.jpg" in title(c,"thunar-7"))
            run("key","alt+Left")
            until(lambda c:"Photos" in title(c,"thunar-7"))
        def behavior():
            click("file")
            click("file-Preferences")
            click("file-Page(2)")
        behavior()
        click("pref-middle")
        click("pref-activate")
        click("pref-click")
        click("file-Dismiss")
        for _ in range(2):
            click("thunar-7")
            time.sleep(.55)
            until(lambda c:"Photos" in title(c,"thunar-7") and "1 selected" in title(c,"status"))
        run("mousemove","--window",xid,*center("thunar-7"),"click","--repeat",2,"--delay",130,1)
        until(lambda c:"beach.jpg" in title(c,"thunar-7"))
        run("key","alt+Left")
        until(lambda c:"Photos" in title(c,"thunar-7"))
        click("thunar-7",2)
        until(lambda c:"Photos" in title(c,"tab-1") and "Photos" in title(c,"thunar-7"))
        behavior()
        click("pref-close")
        click("file-Dismiss")
        click("tab-1",2)
        has("tab-1")
        run("key","ctrl+n")
        wait_for(window,path,lambda s:len(s["dialogs"])==2)
        old=xid
        dialog=1
        xid=str(wait_for(window,path,lambda s:len(s["dialogs"])==2)["dialogs"][1]["id"])
        run("windowfocus",xid)
        behavior()
        until(lambda c:"double" in title(c,"pref-click"))
        click("reset-behavior")
        click("file-Dismiss")
        dialog=0
        xid=old
        run("windowraise",xid,"windowfocus",xid)
        click("tab-1",2)
        until(lambda c:"tab-1" not in c)
        assert json.loads(saved.read_text())["click"]=="single"
        run("keydown","ctrl","mousemove","--window",xid,*center("thunar-7"),"click",2,"keyup","ctrl")
        until(lambda c:"beach.jpg" in title(c,"thunar-7") and "tab-1" in c)
        print("Single click, context menu, double click, tab policies and live reset passed",flush=True)
        return
    if "--preferences" in sys.argv:
        def preferences():
            click("file")
            click("file-Preferences")
            until(lambda c:"Locked" in title(c,"file-Previews"))
        preferences()
        click("file-Previews")
        click("file-Page(2)")
        click("pref-click")
        until(lambda c:"double" in title(c,"pref-click"))
        click("file-Page(4)")
        click("file-Edit(Shortcut(0))")
        run("type","F9")
        run("key","Return")
        click("file-Swap(false)")
        until(lambda c:"F5" in title(c,"file-Edit(Shortcut(0))"))
        click("file-Edit(Shortcut(0))")
        run("type","F9")
        run("key","Return")
        click("file-Swap(true)")
        until(lambda c:"F9" in title(c,"file-Edit(Shortcut(0))") and "F5" in title(c,"file-Edit(Shortcut(3))"))
        click("file-Dismiss")
        run("key","F5")
        until(lambda c:"section-places" not in c)
        preferences()
        click("file-Page(2)")
        until(lambda c:"double" in title(c,"pref-click"))
        print("Preferences lock, shortcut collision, swap and click mode passed",flush=True)
        return
    if "--queue" in sys.argv:
        folder = path.parent / "Local #1"
        dest=folder/"Photos/item00.png"
        dest.write_text("original")
        run("key","Home","key","Right")
        run("key","ctrl+c")
        click("thunar-7")
        until(lambda c:"beach.jpg" in title(c,"thunar-7"))
        run("key","ctrl+v")
        switch("Transfers")
        c=until(lambda c:any(k.startswith("comparison-") for k in c))
        assert len([k for k in c if k.startswith("comparison-")])==2
        switch("Photos")
        run("key","ctrl+w")
        wait_for(window,path,lambda s:len(s["dialogs"])==1)
        switch("Transfers")
        def action(text):
            c=until(lambda c:any(k.startswith("file-Transfer") and text in title(c,k) for k in c))
            click(next(k for k in c if k.startswith("file-Transfer") and text in title(c,k)))
        action("Pause")
        action("Resume")
        action("Apply to all")
        action("Rename")
        wait_for(window,path,lambda s:len(list((folder/"Photos").glob("*.png")))==2)
        assert dest.read_text()=="original"
        assert sorted(f.read_bytes() for f in (folder/"Photos").glob("*.png"))==sorted([b"original",(folder/"item00.png").read_bytes()])
        print("Transfer decision survived browser close, pause, resume and keep both passed",flush=True)
        return

    if "--dialogs" in sys.argv:
        folder=path.parent/"Local #1"
        click("thunar-8",3)
        anchor=has("menu-border")["bounds"]
        assert anchor[0]>150 and anchor[1]>30
        click("selection-more")
        has("file-Edit(Copy)")
        run("key","Left")
        click("file-Info")
        has("file-Apply")
        click("file-Page(1)")
        mode=(folder/"item00.png").stat().st_mode
        click("file-Permission(64)")
        click("file-Page(2)")
        click("file-Dismiss")
        assert (folder/"item00.png").stat().st_mode==mode
        run("key","F2")
        until(lambda c:".png" in title(c,"editor") and "⟧" in title(c,"editor"))
        run("key","ctrl+a")
        run("type","item01")
        until(lambda c:"already" in title(c,"validation"))
        run("key","Return")
        has("editor")
        run("key","Escape")
        assert (folder/"item00.png").exists()
        run("key","ctrl+shift+o")
        click("file-Remember")
        click("file-Edit(Command)")
        run("key","Escape")
        click("file-Dismiss")
        assert not (path.parent/"config/mimeapps.list").exists()
        print("Anchored menus, permission cancellation, extension editing and chooser cancellation passed",flush=True)
        run("key","shift+Right")  # Adjacent files in the default icon grid
        until(lambda c:"2 selected" in title(c,"status"))
        run("key","F2")
        switch("Bulk rename")
        drag("file-Row(0)",center("file-Row(1)"))
        until(lambda c:"item01" in title(c,"file-Row(0)"))
        click("file-Candidate(1)")
        drag("file-Candidate(2)",center("file-Row(0)"))
        has("file-Row(3)")
        click("file-Edit(Name(0))")
        run("type","item00.png")
        run("key","Return")
        click("file-Edit(Name(1))")
        run("type","item00.png")
        run("key","Return")
        until(lambda c:"Duplicate" in title(c,"rename-status-1") and "file-Commit(false)" not in c)
        click("file-Dismiss")
        wait_for(window,path,lambda s:len(s["dialogs"])==1)
        assert (folder/"item00.png").exists() and not (folder/"File-001.png").exists()
        print("Bulk drag, second batch, duplicate detection and cancellation passed",flush=True)
        return

    if "--views" in sys.argv:
        folder = path.parent / "Local #1"
        x, y, w, h = has("thunar-7")["bounds"]
        assert h > 50 and has("thunar-9")["bounds"][1] == y
        run("mousemove", "--window", xid, x-5, y+h//3, "mousedown", 1,
            "mousemove", "--window", xid, *center("thunar-9"))
        until(lambda c: "rubber-0" in c and "3 selected" in title(c,"status"))
        run("key", "Escape", "mouseup", 1)
        until(lambda c: "rubber-0" not in c and "selected" not in title(c,"status"))
        click("view")
        click("views")
        click("default-views")
        click("default-view-3")
        prefs = path.parent / "config/hexface/thunar/views.json"
        assert json.loads(prefs.read_text())["default"] == 2
        run("key","ctrl+2")
        x,y = center("resize-0-Name")
        width = has("sort-0-Name")["bounds"][2]
        drag("resize-0-Name", (x+32,y))
        until(lambda c: c["sort-0-Name"]["bounds"][2] >= width+24)
        drag("sort-0-Size", center("sort-0-Kind"))
        until(lambda c:c["sort-0-Size"]["bounds"][0] > c["sort-0-Kind"]["bounds"][0])
        click("sort-0-Modified")
        until(lambda c:"↑" in title(c,"sort-0-Modified") or "↓" in title(c,"sort-0-Modified"))
        click("sort-0-Name")
        until(lambda c:"item00" in title(c,"thunar-8"))
        x,y = center("scroll-0-v-thumb")
        drag("scroll-0-v-thumb",(x,y+140))
        until(lambda c:"Photos" not in title(c,"thunar-7"))
        run("key","Home")
        until(lambda c:"Photos" in title(c,"thunar-7"))
        run("key","Down")
        run("key","F12")
        until(lambda c:"item00.png" in title(c,"preview-pane"))
        x,y=center("preview-divider")
        drag("preview-divider",(x-25,y))
        until(lambda c:c["preview-divider"]["bounds"][0]<x-15)
        run("key","Down")
        until(lambda c:"item00.png" not in title(c,"preview-pane"))
        run("key","F12")
        print("Headers, scroll thumb and resizable image preview passed",flush=True)
        run("key","ctrl+1")
        run("key","Right")
        until(lambda c:"item02" in title(c,"status"))
        run("key","ctrl+equal")
        run("key","ctrl+equal")
        run("key","ctrl+3")
        run("key","Down")
        until(lambda c:"item03" in title(c,"status"))
        run("key","ctrl+minus")
        run("key","ctrl+0")
        until(lambda c:"100%" in title(c,"status"))
        run("key","ctrl+2")
        run("key","Home")
        click("view")
        click("view-split")
        has("other-0")
        # Start in one pane and hover over the folder in the other.
        run("mousemove","--window",xid,*center("thunar-8"),"mousedown",1,
            "mousemove","--window",xid,*center("other-0"),"keydown","ctrl")
        until(lambda c:"Copy" in title(c,"drag-badge"))
        run("keydown","shift")
        until(lambda c:"Link" in title(c,"drag-badge"))
        run("key","Escape","mouseup",1,"keyup","shift","keyup","ctrl")
        until(lambda c:"drag-badge" not in c)
        assert not (folder/"Photos/item00.png").exists() and (folder/"item00.png").exists()
        click("view")
        click("view-split")
        until(lambda c:"other-0" not in c)
        print("Grid navigation, drag feedback and cancellation passed",flush=True)
        click("view")
        click("click-mode")
        click("thunar-7")
        until(lambda c:"Photos" in title(c,"thunar-7") and "1 selected" in title(c,"status"))
        run("key","shift+Down")
        until(lambda c:"2 selected" in title(c,"status"))
        x,y,w,h=has("thunar-7")["bounds"]
        run("keydown","ctrl","mousemove","--window",xid,x-8,y+h//2,"mousedown",1,
            "mousemove","--window",xid,x+70,y+3*h)
        until(lambda c:"rubber-0" in c and "selected" in title(c,"status"))
        run("key","Escape","mouseup",1,"keyup","ctrl")
        until(lambda c:"rubber-0" not in c and "2 selected" in title(c,"status"))
        run("key","ctrl+f")
        has("editor")
        run("type","beach")
        run("key","Return")
        until(lambda c:"Photos" in title(c,"thunar-7-Location") and "1 result" in title(c,"search-stop"))
        click("search-close")
        until(lambda c:"2 selected" in title(c,"status") and "query" not in c)
        run("key","Home","Return")
        until(lambda c:"beach.jpg" in title(c,"thunar-7"))
        run("key","alt+Left")
        until(lambda c:"Photos" in title(c,"thunar-7"))
        click("view")
        click("click-mode")
        click("thunar-7")
        until(lambda c:"beach.jpg" in title(c,"thunar-7"))
        print("Selection, search, keyboard and click preferences passed",flush=True)
        return
    if "--sidebar" in sys.argv:
        folder = path.parent / "Local #1"
        saved = path.parent / "config/hexface/thunar"
        assert has("sidebar-divider")["bounds"][0]==165
        x,y=center("sidebar-divider")
        drag("sidebar-divider",(x+54,y))
        until(lambda c:c["sidebar-divider"]["bounds"][0]>=215)
        click("section-devices")
        until(lambda c: "place-1" not in c)
        click("section-places", 3)
        click("visibility-place-0")
        until(lambda c: "place-0" not in c)
        prefs = json.loads((saved / "sidebar.json").read_text())
        assert 220 <= prefs["width"] <= 230
        assert "devices" in prefs["collapsed"] and len(prefs["hidden"]) == 1
        click("section-places", 3)
        click("visibility-place-0")
        has("place-0")
        click("section-devices")
        run("key", "ctrl+d")
        has("extra-2")
        click("thunar-7")
        until(lambda c: "beach.jpg" in title(c, "thunar-7"))
        run("key", "ctrl+d")
        has("extra-3")
        drag("place-2", center("place-3"))
        until(lambda c: "Photos" in title(c,"place-2") and "Local #1" in title(c,"place-3"))
        assert json.loads((saved / "bookmarks.json").read_text())[0][0].endswith("/Photos")
        click("place-2", 3)
        has("place-remove")
        run("key", "Escape")
        until(lambda c:"place-remove" not in c)
        print("Section visibility, hidden items, direct bookmark drag and context actions passed",flush=True)
        run("key","Home")
        until(lambda c:"beach.jpg" in title(c,"status"))
        run("key", "Delete")
        original = folder / "Photos/beach.jpg"
        wait_for(window, path, lambda s: not original.exists())
        click("place-3")
        until(lambda c: "Photos" in title(c, "thunar-7"))
        original.parent.rmdir()
        click("place-trash")
        wait_for(window,path,lambda s:s["dialogs"][0]["title"]=="Trash — Hexface Thunar")
        until(lambda c: str(original) in title(c,"trash-item-0-1") and "-" in title(c,"trash-item-0-2"))
        run("key", "Left")
        until(lambda c: "item00" in title(c, "thunar-7"))
        run("key", "alt+Right")
        until(lambda c:"trash:///" in title(c,"location"))
        run("key", "ctrl+shift+n")
        until(lambda c: "editor" not in c and "trash-item-0-0" in c)
        click("trash-item-0-0",3)
        click("restore-selected")
        has("file-Confirm")
        assert not original.parent.exists()
        click("file-Confirm")
        until(lambda c: original.is_file() and "trash-empty" in c)
        click("file-Dismiss")
        until(lambda c: "Photos" in title(c, "thunar-7"))
        print("Trash columns, history, write protection and missing-parent recovery passed",flush=True)
        (folder / "Photos/branch/leaf").mkdir(parents=True)
        run("key", "ctrl+e")
        def tree(c, name):
            return next((k for k in c if k.startswith("place-") and title(c,k).strip().endswith(name)),None)
        def branch(c,name):
            ident = tree(c,name)
            return title(c,ident.replace("place-", "extra-")) if ident else ""
        until(lambda c: branch(c,"Local #1")=="−")
        run("key","Right")
        run("key","Right")
        until(lambda c: tree(c,"branch"))
        run("key","Left")
        until(lambda c: branch(c,"Photos")=="+")
        run("key","Escape")
        def hover(expand):
            # Wait for the pointer notification, independent of X11 redraw latency.
            target = tree(until(lambda c: tree(c, "Photos")), "Photos")
            run("mousemove", "--window", xid, *center("thunar-8"), "sleep", ".12",
                "mousedown", "1", "sleep", ".12",
                "mousemove", "--window", xid, *center(target))
            until(lambda c: str(folder / "Photos") in title(c, "status"))
            if expand:
                until(lambda c: branch(c, "Photos") == "−")
            run("key", "Escape", "mouseup", "1")
        hover(False)
        time.sleep(.9)
        until(lambda c: branch(c, "Photos") == "+")
        hover(True)
        until(lambda c: branch(c,"Photos")=="−" and "Photos" in title(c,"thunar-7"))
        assert not (folder/"Photos/item00.png").exists()
        print("Scrolling tree keyboard expansion and cancelled and timed drag hover passed",flush=True)
        run("key", "ctrl+b")
        has("place-trash")
        run("key", "F9")
        until(lambda c: "section-places" not in c)
        run("key", "F9")
        has("place-trash")
        print("Sidebar keyboard shortcuts passed",flush=True)
        return
    assert not has("thunar-0")["sensitive"]
    for mnemonic, child in [("f", "new-tab"), ("e", "select-all"), ("v", "views"),
                            ("g", "go-home"), ("b", "add-mark"), ("h", "about")]:
        run("key", "alt+" + mnemonic)
        has(child)
        if mnemonic == "v":
            run("key","Right")
            has("choose-Icons")
            run("key","Left")
            has("views")
        run("key","Escape")
        until(lambda c: "menu-border" not in c)
    print("All menu mnemonics and submenu traversal passed", flush=True)
    assert "Local #1" in has("location")["label"]
    assert not {"split","thunar-3","Icons","Details","Compact","zoom-in","preview"} & set(entries(state))
    before = has("location")["bounds"]
    idle = has("status")["label"]
    click("view")
    run("mousemove", "--window", xid, *center("view-columns"))
    until(lambda c:"arrange the columns" in title(c, "status"))
    run("key","Escape")
    until(lambda c:title(c,"status")==idle)
    run("key","ctrl+l")
    assert has("editor")["bounds"] == before
    assert has("search") and has("home")
    run("key","Escape")
    click("view")
    click("view-breadcrumbs")
    # At 500 logical pixels the fixture path overflows, but the active
    # folder must stay visible as the user visits either end of the bar.
    run("windowsize", xid, "500", "510")
    leaf = len((path.parent / "Local #1").parts) - 1
    current = f"crumb-{leaf}"
    parent = f"crumb-{leaf - 1}"
    has("overflow")
    until(lambda c: current in c and parent in c)
    click("overflow")
    until(lambda c: current in c and f"crumb-{leaf - 2}" in c and parent not in c)
    click("crumb-next")
    until(lambda c: current in c and parent in c)
    click(parent, 3)
    has("crumb-tab")
    run("key", "Escape")
    until(lambda c: "menu-border" not in c and current in c)
    run("windowsize", xid, "1060", "610")
    until(lambda c: "overflow" not in c)
    print("Narrow toolbar and breadcrumb scrolling and menus passed", flush=True)

    click("view")
    click("view-tools")
    click("earlier-home")
    click("tool-search")
    click("file-Dismiss")
    until(lambda c:"search" not in c and c["home"]["bounds"][0] < c["thunar-2"]["bounds"][0])
    click("home", 3)
    click("restore-tools")
    click("file-Dismiss")
    has("search")
    until(lambda c: "GiB free" in title(c, "status"))
    click("status")
    click("status-1")
    click("file-Dismiss")
    until(lambda c: "free" not in title(c, "status"))
    run("key", "ctrl+a")
    until(lambda c: "13 selected" in title(c,"status"))
    print("Toolbar, status and selection totals passed", flush=True)
    run("key", "ctrl+l")
    until(lambda c:"Local #1" in title(c,"editor"))
    run("key", "End")
    run("type", "--delay", "55", "/Pho")
    until(lambda c:"Local #1/Pho" in title(c,"editor"))
    run("key", "Tab")
    until(lambda c: "Photos/" in title(c,"editor"))
    run("key", "Return")
    until(lambda c:"beach.jpg" in title(c,"thunar-7"))
    run("key", "ctrl+l")
    run("type", "--delay", "20", "invalid")
    run("key", "Return")
    until(lambda c:"invalid" in title(c,"editor") and "beach.jpg" in title(c,"thunar-7"))
    run("key", "Escape")
    until(lambda c:"beach.jpg" in title(c,"thunar-7"))
    print("Path shortcut, completion and cancellation passed", flush=True)
    click("thunar-0")
    until(lambda c:"Photos" in title(c,"thunar-7"))
    run("key","ctrl+a")
    until(lambda c:"13 selected" in title(c,"status"))
    click("view")
    click("view-split")
    x,y=center("divider")
    drag("divider",(x+92,y))
    until(lambda c:c["divider"]["bounds"][0]>x+60)
    run("key","ctrl+t")
    has("tab-1")
    run("windowsize",xid,"640","510")
    def fitted(c):
        return all(c[name]["bounds"][0]+c[name]["bounds"][2] <= 640
                   for name in ("pane-0","pane-1","tab-1","divider",current,"tab-new"))
    until(fitted)
    click("pane-0")
    has("inactive-tab-1")
    click("pane-1")
    has("tab-1")
    run("windowsize",xid,"1060","610")
    until(lambda c: c["status"]["bounds"][2] == 1060 and "overflow" not in c)
    click("pane-0")
    has("inactive-tab-1")
    click("pane-1")
    has("tab-1")
    click("view")
    click("view-split")
    until(lambda c:"divider" not in c)
    until(lambda c: "13 selected" in title(c,"status"))
    print("Independent notebooks, divider and retained selection passed", flush=True)
    for i in range(1,5):
        if i == 1:
            run("key","ctrl+t")
        else:
            click("tab-new")
        has("tab-"+str(i))
    click("thunar-7")
    until(lambda c:"beach.jpg" in title(c,"thunar-7"))
    wait_for(window,path,lambda s:s["dialogs"][0]["title"]=="Photos — Hexface Thunar")
    drag("tab-4",center("tab-1"))
    until(lambda c:"Photos" in title(c,"tab-1"))
    click("tab-close-3")
    until(lambda c:"tab-4" not in c and "Photos" in title(c,"tab-1"))
    click("tab-1",3)
    click("tab-detach")
    wait_for(window, path, lambda s:len(s["dialogs"]) == 2)
    print("Five tabs, drag reorder, background close and detach passed",flush=True)


def check_wayland(window, path, root):
    def send(op, **args):
        tmp = root / "next"
        tmp.write_text(json.dumps(dict(op=op, sequence=time.monotonic_ns(), **args)))
        tmp.replace(root / "command.json")
        time.sleep(.12)

    def click(name):
        state = wait_for(window, path, lambda s: name in s["controls"])
        x, y, w, h = state["controls"][name]
        for op in ("move", "press", "release"):
            send(op, x=x+w//2+2, y=y+h//2+25)

    def key(code):
        tmp = root / "next"
        tmp.write_text(json.dumps(dict(op="key", key=code, sequence=time.monotonic_ns())))
        tmp.replace(root / "command.json")

    state = wait_for(window, path, lambda s: "Photos" in s["rows"][0])
    if "--address" in sys.argv:
        state = wait_for(window, path, lambda s: s["previews"] == 1 and "location" in s["controls"])
        x, y, w, h = state["controls"]["location"]
        for op, dx in (("move", w-20), ("press", w-20), ("move", 8), ("release", 8)):
            send(op, x=x+dx+2, y=y+h//2+25)
        wait_for(window, path, lambda s: "editor" in s["controls"])
        key(53)  # Replace the selected path with /
        time.sleep(.2)
        key(28)
        wait_for(window, path, lambda s: s["path"] == "/" and "editor" not in s["controls"])
        print("Wayland pointer selection and path replacement passed")
        return
    if "--preferences" in sys.argv:
        for _ in range(3):
            click("file")
            click("file-Preferences")
            wait_for(window,path,lambda s:"file-Previews" in s["controls"])
            click("file-Previews")
            click("file-Page(2)")
            click("pref-click")
            click("file-Dismiss")
        assert json.loads((path.parent/"config/hexface/thunar/interaction.json").read_text())["click"]=="single"
        print("Wayland locked preference and click mode passed",flush=True)
        return
    wait_for(window,path,lambda s:s["mode"]=="Icons" and s["previews"]==1)
    click("view")
    click("views")
    click("choose-Details")
    wait_for(window,path,lambda s:s["mode"]=="Details")
    click("section-places")
    wait_for(window,path,lambda s:"place-trash" not in s["controls"])
    click("section-places")
    click("place-trash")
    wait_for(window,path,lambda s:s["path"]=="trash:///" and "trash-empty" in s["controls"])
    key(105)
    wait_for(window,path,lambda s:"Photos" in s["rows"][0])
    key(15)  # Tab enters the toolbar
    first = wait_for(window, path, lambda s: s["keyboard_focus"])["keyboard_focus"]
    key(106)
    wait_for(window, path, lambda s: s["keyboard_focus"] and s["keyboard_focus"] != first)
    key(1)  # Escape returns to the file list
    wait_for(window, path, lambda s: s["keyboard_focus"] is None)
    key(108)
    wait_for(window, path, lambda s: s["selected"] == 0)
    key(28)
    wait_for(window, path, lambda s: "beach.jpg" in s["rows"][0])
    key(105)
    wait_for(window, path, lambda s: "Photos" in s["rows"][0] and s["selected"] == 0)
    key(106)
    wait_for(window, path, lambda s: "beach.jpg" in s["rows"][0])

    key(105)
    wait_for(window, path, lambda s: "Photos" in s["rows"][0])
    click("file")
    click("new-tab")
    wait_for(window, path, lambda s: s["tabs"] == 2)
    click("view")
    click("view-split")
    wait_for(window, path, lambda s: s["panes"] == 2)
    click("thunar-7")
    state=wait_for(window, path, lambda s: "beach.jpg" in s["rows"][0])
    # Cross the split, leave a folder before its hover delay and decline the drop.
    other="pane-"+str(1-state["active"])
    for op,name in [("move","thunar-7"),("press","thunar-7"),("move","other-0"),("move",other)]:
        x,y,w,h=state["controls"][name]
        send(op,x=x+w//2+2,y=y+h//2+25)
    time.sleep(.9)
    send("release",x=x+w//2+2,y=y+h//2+25)
    wait_for(window,path,lambda s:"file-Drop(Move)" in s["controls"])
    click("file-Dismiss")
    assert not (path.parent/"Local #1/beach.jpg").exists()
    click("view")
    click("view-split")
    wait_for(window, path, lambda s: "Photos" in s["rows"][0] and s["panes"] == 1)
    click("search")
    key(2)
    time.sleep(.15)
    key(28)
    wait_for(window, path, lambda s: "Results" in s["status"] and "item01" in s["rows"])
    click("search")
    key(108)
    wait_for(window, path, lambda s: s["selected"] == 0)
    click("view")
    click("views")
    click("choose-Icons")
    wait_for(window, path, lambda s: s["mode"] == "Icons" and s["previews"] == 1)
    rtl_file=path.parent/"Local #1"/("item00z " + "مستند طويل " * 6 + ".txt")
    rtl_file.touch()
    wait_for(window,path,lambda s: any("مستند" in row for row in s["rows"]) and s["icons"]>0)
    key(15)
    focus=wait_for(window,path,lambda s:s["keyboard_focus"])["keyboard_focus"]
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "move container to output HEADLESS-2"])
    wait_for(window, path, lambda s: s["scale"] == 180 and s["mode"] == "Icons" and s["selected"] == 0)
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "focus output HEADLESS-2"])
    for factor,units in (("1.25",150),("1.75",210),("2",240),("1.5",180)):
        sp.check_call([os.environ["HEXTK_SWAYMSG"],"output HEADLESS-2 scale "+factor])
        wait_for(window,path,lambda s:s["scale"]==units and s["keyboard_focus"]==focus
                 and s["selected"]==0 and s["icons"]>0 and "thunar-7" in s["controls"])
    key(1)
    rtl_file.unlink()
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "move container to output HEADLESS-1"])
    wait_for(window, path, lambda s: s["scale"] == 120)
    sp.check_call([os.environ["HEXTK_SWAYMSG"], "focus output HEADLESS-1"])
    click("file")
    menu = wait_for(window, path, lambda s: "file-Dismiss" in s["controls"])
    if "file-Storage(List)" not in menu["controls"]:
        click("file-More(true)")
    click("file-Storage(List)")
    wait_for(window, path, lambda s: "file-Storage(Defaults)" in s["controls"])
    click("file-Dismiss")
    click("file")
    click("file-Edit(Folder)")
    key(2)
    time.sleep(.18)
    key(28)
    folder = path.parent / "Local #1"
    wait_for(window, path, lambda s: (folder / "1").is_dir() and s["rows"][0] == "1" and s["selected"] == 0)
    click("file")
    click("file-Undo")
    wait_for(window, path, lambda s: not (folder / "1").exists() and s["rows"][0] == "Photos")
    key(102)
    time.sleep(.2)
    key(106)
    wait_for(window,path,lambda s:s["selected"]==1)
    click("file")
    click("file-Copy(false)")
    # Check both wire formats from an independent Wayland client.
    send("press", output="HEADLESS-2", x=20, y=20, width=534, height=400)
    send("button", output="HEADLESS-2", state=0)
    peer_state = root / "status.json"
    wait_for(window, peer_state, lambda s: s["selection"] and
             "text/uri-list" in s["offers"][str(s["selection"])])
    for mime,prefix in [("text/uri-list",""),("x-special/gnome-copied-files","copy\n")]:
        send("receive",mime=mime)
        result=wait_for(window,peer_state,lambda s:s["received_mime"]==mime)
        assert result["received_text"].rstrip()==prefix+(folder/"item00.png").as_uri()
    click("thunar-7")
    wait_for(window,path,lambda s:s["path"].endswith("/Photos"))
    click("file")
    click("file-Paste(false)")
    wait_for(window,path,lambda s:(folder/"Photos/item00.png").is_file() and "item00.png" in s["rows"])
    click("file")
    click("file-Trash")
    wait_for(window,path,lambda s:not (folder/"Photos/item00.png").exists())
    click("file")
    click("file-Bin")
    click("file-Restore(0)")
    wait_for(window,path,lambda s:(folder/"Photos/item00.png").exists() and "file-Dismiss" in s["controls"])
    click("file-Dismiss")
    click("thunar-0")
    wait_for(window,path,lambda s:s["path"]==str(folder))
    state=wait_for(window,path,lambda s:"thunar-9" in s["controls"])
    for op,name in [("move","thunar-9"),("press","thunar-9"),("move","thunar-7"),("release","thunar-7")]:
        x,y,w,h=state["controls"][name]
        send(op,x=x+w//2+2,y=y+h//2+25)
    click("file-Drop(Link)")
    wait_for(window,path,lambda s:(folder/"Photos/item01").is_symlink())
    click("view")
    click("view-breadcrumbs")
    click("root")
    wait_for(window, path, lambda s: s["path"] == "/")
    click("file")
    if "--locale" in sys.argv:
        key(1)
        wait_for(window, path, lambda s: "detach" not in s["controls"])
        click("window-close")
        assert window.wait(timeout=8)==0
        print("Wayland localized navigation, scaling and close passed",flush=True)
        return
    click("detach")
    wait_for(window, path, lambda s: len(s["windows"]) == 2)
    time.sleep(.7)
    wait_for(window, path, lambda s: len(s["windows"]) == 2 and all(w["scale"] for w in s["windows"]))


def run(home, children):
    binary = Path(sys.argv[1]).resolve() / "hexface-thunar"
    folder = home / "Local #1"
    (folder / "Photos").mkdir(parents=True)
    (folder / "Photos/beach.jpg").touch()
    (folder / ".hidden").touch()
    for i in range(12):
        if i == 1 and "--locale" in sys.argv and "--wayland" not in sys.argv:
            os.mkfifo(home / "device")
            (folder / "item01").symlink_to(home / "device")
        else:
            (folder / f"item{i:02}").touch()
    if "--input" in sys.argv:
        (folder / "item01").chmod(0o700)
    # A real one-pixel RGBA PNG plus the malformed JPEG in Photos.
    import struct
    import zlib
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    (folder / "item00").rename(folder / "item00.png")
    (folder / "item00.png").write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", 1, 1, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"\0\xff\x33\x22\xff")) + chunk(b"IEND", b""))
    status = home / "status"
    args = [binary, "--standalone", "--duration", "85", "--status-file", status, folder.as_uri()]
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
               XDG_CACHE_HOME=str(home / "cache"), XDG_DATA_HOME=str(home / "data"))
    env["LC_ALL"]="pt_BR.UTF-8" if "--locale" in sys.argv else "C.UTF-8"
    data = json.loads(sp.check_output([binary, "--list", folder.as_uri()], env=env))
    assert len(data["items"]) == 13 and data["items"][0]["directory"]
    if "--views" in sys.argv:
        for i in range(12, 30):
            (folder / f"item{i:02}").touch()
    wayland = "--wayland" in sys.argv
    if wayland:
        assert env.get("HEXTK_WAYLAND_PRIVATE") == "1" and "DISPLAY" not in env
        root = Path(env["XDG_RUNTIME_DIR"]) / "peer"
        peer = sp.Popen(["/usr/bin/python3", "apps/hexface/tests/fixtures/wayland_input_peer.py", root],
                        env=os.environ, stdout=sp.PIPE, text=True)
        children.append(peer)
        assert peer.stdout.readline().strip() == "ready"
        sp.check_call([env["HEXTK_SWAYMSG"], "focus output HEADLESS-1"])
    else:
        env.pop("WAYLAND_DISPLAY", None)
        env.update(XDG_RUNTIME_DIR=str(home), XDG_SESSION_TYPE="x11",
                   DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent-test-bus")
        display = sp.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1280x900x24",
                            "-extension", "GLX", "-nolisten", "tcp"], stdout=sp.PIPE, text=True, env=env)
        children.append(display)
        number = display.stdout.readline().strip()
        assert number.isnumeric()
        env["DISPLAY"] = ":" + number
        bus = sp.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                       env=env, stdout=sp.PIPE, text=True)
        children.append(bus)
        env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
    if "--preferences" in sys.argv:
        system=home/"system/xfce4/xfconf/xfce-perchannel-xml"
        system.mkdir(parents=True)
        (system/"hexface-thunar.xml").write_text('<channel name="hexface-thunar" version="1.0"><property name="previews" type="bool" value="true" unlocked="no-such-user-73"/></channel>')
        env["XDG_CONFIG_DIRS"]=str(home/"system")
        daemon=sp.Popen([binary.with_name("hexconfd")],env=env)
        children.append(daemon)
        for _ in range(50):
            if "org.xfce.Xfconf" in sp.check_output(["dbus-send","--session","--print-reply","--dest=org.freedesktop.DBus","/","org.freedesktop.DBus.ListNames"],env=env,text=True):
                break
            time.sleep(.05)
        assert daemon.poll() is None
    window = sp.Popen(args, env=env)
    children.append(window)
    if wayland:
        check_wayland(window, status, root)
    elif any(opt in sys.argv for opt in ("--address","--input","--locale","--chrome","--sidebar","--views","--dialogs","--queue","--preferences")):
        check_chrome(window, status, env)
    else:
        check_x11(window, status, env)
    print("Thunar native navigation passed on", "Wayland" if wayland else "X11")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        processes = []
        try:
            run(Path(directory), processes)
        finally:
            for child in reversed(processes):
                child.terminate()
                try:
                    child.wait(timeout=3)
                except sp.TimeoutExpired:
                    child.kill()
                    child.wait()
