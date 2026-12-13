#!/usr/bin/env python3
"""Exercise the Rust inventory on disposable X11, Wayland and guest displays."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import subprocess as sp
import tempfile


def probe(*args, env, fail=False):
    run = sp.run([tool, *args], env=env, capture_output=True, timeout=10)
    if fail:
        assert run.returncode != 0, args
        return
    assert run.returncode == 0, (args, run.stderr)
    return json.loads(run.stdout)


@contextmanager
def server(program, options, env):
    with sp.Popen([program, "-displayfd", "1", "-nolisten", "tcp", "-noreset", *options],
                  env=env, stdout=sp.PIPE) as child:
        try:
            assert select.select([child.stdout], [], [], 10)[0], program
            number = child.stdout.readline().strip()
            assert number.isdigit(), program
            yield dict(env, DISPLAY=":" + number.decode())
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(5)
                except sp.TimeoutExpired:
                    child.kill()


def local(root):
    env = dict(PATH="/usr/bin:/bin", HOME=str(root), XDG_RUNTIME_DIR=str(root))
    data = probe("catalog", env=env)
    assert len(data["plugins"]) == 23
    assert data["protocols"]["xdg_surface"]["source"].startswith("stable/")
    assert data["protocols"]["zwlr_layer_shell_v1"]["version"] >= 4
    text = "[Xfce Panel]\nType=X-XFCE-PanelPlugin\nX-XFCE-Module=clipman\nX-XFCE-API=2.0\n"
    (root / "xfce4-clipman-plugin.desktop").write_text(text)
    (root / "weather.desktop").write_text(text)
    (root / "places.desktop").symlink_to(root / "weather.desktop")
    (root / "battery.desktop").write_bytes(b"x" * 131073)
    os.mkfifo(root / "netload.desktop")
    result = probe("plugins", root, env=env)
    assert not result["modules_loaded"]
    rows = {item["id"]: item["descriptor"] for item in result["additional_plugins"]}
    assert rows["xfce4-clipman-plugin"] == "matched"
    assert rows["weather"] == "module-mismatch"
    assert rows["pulseaudio"] == "missing"
    assert all(rows[name] == "invalid" for name in ("places", "battery", "netload"))
    print("Pinned sources and plugin descriptor checks passed")
    with server("/usr/bin/Xvfb", ["-screen", "0", "800x600x24"], env) as display:
        result = probe("x11", env=display)
        assert result["backend"] == "x11" and result["screen_pixels"] == [800, 600]
        probe("wayland", env=display, fail=True)
        probe("xwayland", env=display, fail=True)
    print("Private X11 refused guest classification and Wayland fallback")


def wayland():
    assert os.environ.get("HEXTK_WAYLAND_PRIVATE") == "1" and "DISPLAY" not in os.environ
    result = probe("wayland", env=os.environ)
    assert result["managed_login_ready"] and not result["blockers"]
    assert result["outputs"] == 2 and result["fractional_scale"]
    assert not result["xwayland_required"]
    probe("x11", env=os.environ, fail=True)
    print("Private native Wayland passed with two outputs and no DISPLAY")
    with server("/usr/bin/Xwayland", ["-geometry", "320x180"], os.environ) as guest:
        assert probe("xwayland", env=guest)["xwayland_extension"]
        probe("x11", env=guest, fail=True)
        assert probe("wayland", env=guest)["backend"] == "wayland"
        probe("wayland", env=dict(guest, WAYLAND_DISPLAY="missing-test-socket"), fail=True)
    print("Optional XWayland guest detected independently, no fallback")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("--wayland", action="store_true")
    options = parser.parse_args()
    tool = options.build.resolve() / "hexface-platform"
    if options.wayland:
        wayland()
    else:
        with tempfile.TemporaryDirectory() as directory:
            local(Path(directory))
