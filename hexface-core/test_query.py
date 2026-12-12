#!/usr/bin/python3
"""Compare both command lines on both services, always using disposable profiles."""
from contextlib import ExitStack
from pathlib import Path
import select
import signal
import subprocess as sp
import tempfile

from test_service import CLIENT, DAEMON, call
from test_storage import UPSTREAM, profile, put, session


def environment(tmp):
    return dict(profile(tmp), DBUS_SESSION_BUS_ADDRESS=f"unix:path={tmp}/bus")


def run(env, exe, *args, ok=True):
    p = sp.run([exe, *args], env=env, capture_output=True, text=True, timeout=5)
    assert p.returncode == (0 if ok else 1), (p.args, p.returncode, p.stdout, p.stderr)
    if not ok:
        assert p.stderr and not p.stdout, p
    return p.stdout


def commands(tmp, provider):
    put(tmp, "user", "sample", '<property name="seed" type="string" value="existing"/>')
    put(tmp, "high", "managed",
        '<property name="fixed" type="bool" value="true" unlocked="no-such-user-73"/>'
        '<property name="message" type="string" value="default"/>')
    env = environment(tmp)
    with session(tmp, provider) as bus:
        def compare(*args, ok=True):
            expected = run(env, "xfconf-query", *args, ok=ok)
            result = run(env, CLIENT, *args, ok=ok)
            assert expected == result, (args, expected, result)
            return result

        def query(*args, ok=True):
            return run(env, CLIENT, "-c", "sample", *args, ok=ok)

        compare("-l")
        # Block a recursive reset before touching an unlocked sibling.
        run(env, CLIENT, "-c", "managed", "-p", "/message", "-s", "keep")
        run(env, CLIENT, "-c", "managed", "-p", "/", "-rR", ok=False)
        assert compare("-c", "managed", "-p", "/message") == "keep\n"
        compare("-c", "sample", "-l")
        compare("-c", "sample", "-p", "/missing", ok=False)
        for kind, text in [("bool","false"), ("string","α β"), ("int","-22"), ("uint","0x40"),
                           ("uint64",str(2**64-1)), ("int64",str(-2**63)), ("double","0.125"),
                           ("uchar","255")]:
            args = ["-c","sample","-p","/"+kind]
            run(env, "xfconf-query", *args, "-n","-t",kind,"-s",text)
            before = call(bus, "GetProperty", "ss", "sample", "/"+kind)
            query("-p", "/"+kind, "-r")
            query("-p", "/"+kind, "-n", "-t",kind,"-s",text)
            assert before.equal(call(bus, "GetProperty", "ss", "sample", "/"+kind))
            compare(*args)
        query("--property=/string", "--set=")
        assert compare("-c","sample","-p","/string") == "\n"
        query("-p","/bool","-T")
        assert query("-p","/bool") == "true\n"
        query("-p","/group/a","-n","-t","string","-s","one","-t","int","-s","2")
        query("-p","/group/a","-s","other","-s","3")
        query("-p","/group2","-na","-t","bool","-s","true")
        for key in ("/group/a", "/group2"):
            compare("-c","sample","-p",key)
        for flags in ("-l","-lv"):
            compare("-c","sample",flags)
            compare("-c","sample",flags,"-p","/group")
        assert "  sample\n" in compare("-l")
        before = query("-lv")
        for invalid in ("-p /missing -n -s 1", "-p /missing -s 1 -t int",
                        "-p /group/a -s bad -s nope", "-p /group/a -s value",
                        "-p /int -s 1 -s 2 -t int", "-p /int -T","-p /int -nr"):
            compare("-c","sample",*invalid.split(),ok=False)
        for invalid in ("-p /int -Tr", "-p /int -T -s 2","-p /int -R","-p / -r",
                        "-p /int -s 1 -t int -t int", "-p /int -s 2147483648",
                        "-p /int -s 2 -l", "-p /int -n -s 1 -m"):
            query(*invalid.split(),ok=False)
        assert before == query("-lv")
        for edit in (["-T"], ["-r"], ["-s","false"]):
            run(env,CLIENT,"-c","managed","-p","/fixed",*edit,ok=False)
        run(env,CLIENT,"-c","managed","-p","/message","-s","temporary")
        run(env,CLIENT,"-c","managed","-p","/message","-r")
        assert compare("-c","managed","-p","/message") == "default\n"
        query("-p","/group","-rR")
        assert not query("-l","-p","/group")
        assert query("-p","/group2")
        query("-p","/","-rR")
        assert not query("-l")


def line(proc):
    assert select.select([proc.stdout],[],[],4)[0], "monitor timed out"
    data = proc.stdout.readline()
    assert data, (proc.args, proc.poll())
    return data.decode().rstrip("\n")


def stop(p):
    if p.poll() is None:
        p.send_signal(signal.SIGINT)
        p.wait(timeout=4)


def monitors(tmp, provider):
    env = environment(tmp)
    with ExitStack() as stack:
        with session(tmp, provider):
            def monitor(exe, path):
                p = sp.Popen([exe,"-c","events","-mv","-p",path],env=env,stdout=sp.PIPE,
                             stderr=sp.PIPE,bufsize=0)
                stack.callback(stop,p)
                assert line(p)=='Start monitoring channel "events":' and line(p)==""
                return p
            a=monitor(CLIENT,"/a")
            ref=monitor("xfconf-query","/a")
            b=monitor(CLIENT,"/b/")
            def update(exe,key,value):
                args=["-n","-t","string","-s",value] if value is not None else ["-r"]
                run(env,exe,"-c","events","-p",key,*args)
            for key, value in [("/a/x","one"),("/ab","two"),("/a/x",None)]:
                update("xfconf-query",key,value)
                assert line(a)==line(ref)
            run(env, CLIENT, "-c", "events", "-p", "/a/array", "-na", "-t", "int", "-s", "1")
            assert line(a) == line(ref) == "set: /a/array ((null))"
            update(CLIENT,"/b/x","first")
            assert line(b)=="set: /b/x (first)"
            stop(a)
            assert a.returncode == -signal.SIGINT
            update(CLIENT,"/b/x","second")
            assert line(b)=="set: /b/x (second)"
            update(CLIENT,"/a/end","last")
            assert line(ref)=="set: /a/end (last)"
            stop(ref)
        # The remaining monitor must release its subscription on bus loss.
        assert b.wait(timeout=4) != 0


if __name__ == "__main__":
    for provider in (DAEMON, UPSTREAM):
        for check in (commands, monitors):
            with tempfile.TemporaryDirectory() as tmp:
                check(Path(tmp),provider)
                print(provider.name,check.__name__,"passed",flush=True)
