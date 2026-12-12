#!/usr/bin/python3
"""Reference library probes and a harmless recorder for tests/launch.rs."""
import ctypes as c
import os
from pathlib import Path
import sys
import time

mode, *args = sys.argv[1:]


def emit(*values):
    for value in values:
        sys.stdout.buffer.write((value if isinstance(value, bytes) else str(value).encode()) + b"\0")


if mode == "record":
    if args[0] == "wait":
        # A startup timeout must release feedback while the child is live.
        deadline = time.monotonic() + 8
        while not Path("release").exists():
            if time.monotonic() > deadline:
                sys.exit(8)
            time.sleep(.01)
    with open(os.environ["OUTPUT"], "wb") as stream:
        for item in [os.getcwd(), *(os.getenv(k, "") for k in
                     ("MARK", "DISPLAY", "DESKTOP_STARTUP_ID", "XDG_ACTIVATION_TOKEN")), *args[1:]]:
            stream.write(item.encode() + b"\0")
    sys.exit(7)

lib = c.CDLL("libxfce4util.so.7")
S, I, P = c.c_char_p, c.c_int, c.c_void_p


def func(name, result, *types):
    f = getattr(lib, name)
    f.argtypes, f.restype = types, result
    return f


def parse(text):
    argv = c.POINTER(S)()
    n = I()
    assert func("g_shell_parse_argv", I, S, P, P, P)(text, c.byref(n), c.byref(argv), None)
    emit(*argv[:n.value])


if mode == "expand":
    env = (S * 3)(b"VALUE=first value", b"VALUE=second", None)
    for text in args:
        emit(func("xfce_expand_variables", S, S, P)(text.encode(), env))
elif mode == "text":
    for arg in args:
        raw = arg.encode()
        for n in (-1, 0, 2, 5):
            data = c.create_string_buffer(raw)
            emit(func("xfce_utf8_remove_controls", S, P, c.c_ssize_t, P)(data, n, None),
                 func("xfce_utf8_strndup", S, S, c.c_ssize_t)(raw, n))
        buf = func("g_string_new", P, S)(b"")
        func("xfce_g_string_append_quoted", None, P, S)(buf, raw)
        quoted = func("g_string_free", S, P, I)(buf, 0)
        emit(quoted)
        parse(quoted)
elif mode == "desktop":
    command, icon, name, uri, *inputs = [v.encode() for v in args]
    items = None
    for item in inputs:
        items = func("g_slist_append", P, P, S)(items, item)
    parse(func("xfce_expand_desktop_entry_field_codes", S, S, P, S, S, S, I)(
        command, items, icon, name, uri, 0))
elif mode == "unescape":
    for arg in args:
        emit(func("xfce_unescape_desktop_entry_value", S, S)(arg.encode()))
elif mode == "files":
    directory, *uris = args
    for _ in range(2):
        emit(func("xfce_mkdirhier", I, S, c.c_ulong, P)(os.fsencode(directory), 0o700, None))
    for uri in uris:
        emit(func("xfce_create_shared_thumbnail_path", S, S, S)(uri.encode(), b"normal") or b"")
elif mode == "approval":
    file = func("g_file_new_for_path", P, S)(os.fsencode(args[0]))
    assert func("xfce_g_file_metadata_is_supported", I, P)(file)
    if len(args) > 1:
        assert func("xfce_g_file_set_trusted", I, P, I, P, P)(file, int(args[1]), None, None)
    emit(func("xfce_g_file_create_checksum", S, P, P, P)(file, None, None),
         func("xfce_g_file_is_trusted", I, P, P, P)(file, None, None))
else:
    raise ValueError(mode)
