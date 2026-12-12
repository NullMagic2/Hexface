#!/usr/bin/python3
"""Small reference probes called only in the private profiles of utilities.rs."""
import ctypes as c
import gettext
import locale
import os
from pathlib import Path
import shlex
import struct
import subprocess as sp
import sys

root = Path(sys.argv[1])
assert root.is_absolute() and root == Path(os.environ["HOME"])
lib = c.CDLL("libxfce4util.so.7")
S, I, P = c.c_char_p, c.c_int, c.c_void_p
strings = c.POINTER(S)


def func(name, result, *args):
    f = getattr(lib, "xfce_" + name)
    f.argtypes, f.restype = args, result
    return f


def vector(ptr):
    return list(iter(iter(ptr).__next__, None)) if ptr else []


def emit(*items):
    for item in items:
        sys.stdout.buffer.write((item if isinstance(item, bytes) else str(item).encode()) + b"\0")


def resources():
    dirs = func("resource_dirs", strings, I)
    push = func("resource_push_path", None, I, S)
    pop = func("resource_pop_path", None, I)
    for kind in range(5):
        emit(*vector(dirs(kind)), "|")
    for name in ("first", "second"):
        push(1, os.fsencode(root / name))
        emit(*vector(dirs(1)), "|")
    for _ in range(2):
        pop(1)
        emit(*vector(dirs(1)), "|")
    if "XDG_CONFIG_HOME" in os.environ:
        emit(*vector(func("resource_lookup_all", strings, I, S)(1, b"hex-test/A.rc")))
        for unique in (0, 1):
            paths = func("resource_match", strings, I, S, I)(1, b"hex-test/?.rc", unique)
            emit(*sorted(vector(paths)), "|")
        emit(func("resource_save_location", S, I, S, I)(1, b"save/sub/file", 0))


def rc():
    r = func("rc_simple_open", P, S, I)(os.fsencode(root / "read.rc"), 1)
    assert r
    emit(*vector(func("rc_get_groups", strings, P)(r)))
    emit(*vector(func("rc_get_entries", strings, P, S)(r, b"View")))
    func("rc_set_group", None, P, S)(r, b"View")
    read = func("rc_read_entry", S, P, S, S)
    emit(read(r, b"Label", b"missing"),
         func("rc_read_entry_untranslated", S, P, S, S)(r, b"Label", b"missing"),
         read(r, b"Empty", b"fallback"), read(r, b"Missing", b"fallback"),
         read(r, b"Escaped", b"missing"))
    for key in (b"Flag", b"Other", b"Missing"):
        emit(func("rc_read_bool_entry", I, P, S, I)(r, key, 1))
    for key in (b"Number", b"Bad", b"Missing"):
        emit(func("rc_read_int_entry", I, P, S, I)(r, key, 77))
    emit(*vector(func("rc_read_list_entry", strings, P, S, S)(r, b"List", b";")))
    func("rc_close", None, P)(r)


def layered():
    r = func("rc_config_open", P, I, S, I)(1, b"hex-test/app.rc", 1)
    assert r
    func("rc_set_group", None, P, S)(r, b"View")
    for key in (b"Mode", b"Other", b"Flag"):
        emit(func("rc_read_entry", S, P, S, S)(r, key, b"missing"))
    func("rc_close", None, P)(r)


def catalogs():
    match = func("locale_match", I, S, S)
    for requested in (b"pt_BR.UTF-8@desk", b"pt_BR@desk", b"pt", b"C"):
        for candidate in (b"pt", b"pt_BR", b"pt_BR.UTF-8", b"pt_BR@desk", b"C"):
            emit(match(requested, candidate))
    locale.setlocale(locale.LC_MESSAGES, "pt_BR.utf8")
    for kind in ("file", "dir"):
        emit(func("get_" + kind + "_localized", S, S)(os.fsencode(root / kind)))
    # Two singular messages including the header, with a sorted original table.
    for encoding, order in (("UTF-8", "<"), ("UTF-8", ">"), ("bogus", "<")):
        name = {("UTF-8", "<"): "desk", ("UTF-8", ">"): "big"}.get((encoding, order), "bad")
        path = root / "pt/LC_MESSAGES" / (name + ".mo")
        path.parent.mkdir(parents=True, exist_ok=True)
        fields = [b"", b"Open", f"Content-Type: text/plain; charset={encoding}\n".encode(), "Abrir".encode()]
        blob = bytearray(struct.pack(order + "7I", 0x950412de, 0, 2, 28, 44, 0, 0))
        payload = bytearray()
        for field in fields:
            blob.extend(struct.pack(order + "II", len(field), 60 + len(payload)))
            payload.extend(field + b"\0")
        path.write_bytes(blob + payload)
        if name == "desk":
            emit(gettext.translation(name, root, languages=["pt_BR"]).gettext("Open"))


def kiosk():
    # Compile the downloaded query and policy implementation with only the
    # system policy directory relocated. Do not touch the host's kioskrc.
    repo = Path(__file__).resolve().parent.parent
    src = next(p / "libxfce4util-4.20.1" for p in
               (repo / "reference/upstream", repo / "work/xfce-native/upstream")
               if (p / "libxfce4util-4.20.1/libxfce4util/xfce-kiosk.c").exists())
    flags = shlex.split(sp.check_output(["pkg-config", "--cflags", "--libs", "gio-2.0"], text=True))
    headers = "SYS_TYPES SYS_STAT GRP PWD STRING TIME UNISTD STDLIB".split()
    exe = root / "xfce4-kiosk-query"
    sp.run(["cc", "-I.", "-Ilibxfce4util", *[f"-DHAVE_{h}_H" for h in headers],
            f'-DKIOSKDIR="{root}"', '-DKIOSKDEF="ALL"', '-DCOPYRIGHT_YEAR="2024"',
            '-DVERSION_FULL="4.20.1"', '-DPACKAGE_BUGREPORT=""',
            "libxfce4util/xfce-kiosk.c", "xfce4-kiosk-query/main.c",
            "-o", exe, *flags, "-l:libxfce4util.so.7"], cwd=src, check=True)
    sys.stdout.buffer.write(sp.check_output([exe, "panel", *sys.argv[3:]]))


if __name__ == "__main__":
    {"resources": resources, "rc": rc, "layered": layered, "catalogs": catalogs,
     "kiosk": kiosk}[sys.argv[2]]()
