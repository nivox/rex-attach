#!/usr/bin/env python3
"""Exercise Kitty keyboard protocol syncing and shortcuts in a disposable Rex session."""
from smoke_support import Screen, api_client, open_terminal, controlling_terminal, wait_until
import argparse
import os
import select
import subprocess
import sys
import tempfile
import termios
import uuid


def run(args):
    api = api_client(args.socket)
    with tempfile.TemporaryDirectory(prefix="rex-attach-keyboard-") as directory:
        log = directory + "/input"
        program = r'''
import os, sys, tty
tty.setraw(0)
def emit(data): os.write(1, data)
emit(b"\x1b[>1uKITTY_1_READY\r\n")
with open(sys.argv[1], "ab", buffering=0) as log:
    while True:
        data = os.read(0, 4096)
        if not data:
            break
        log.write(data)
        if data in (b"A", b"\x1b[65;2u", b"\x1b[97:65;2u"):
            emit(b"\x1b[>31uKITTY_ALL_READY\r\n")
        elif data in (b"P", b"\x1b[80;2u", b"\x1b[112:80;2:1;80u"):
            emit(b"\x1b[<uKITTY_POP1_READY\r\n")
        elif data in (b"Z", b"\x1b[90;2u", b"\x1b[122:90;2:1;90u"):
            emit(b"\x1b[<uKITTY_OFF_READY\r\n")
        elif data in (b"R", b"\x1b[82u", b"\x1b[114;1:1;114u"):
            emit(b"\x1b[>1uKITTY_REENABLED\r\n")
'''
        layout = {
            "block": {
                "flavor": "com.superlogical.terminal.shell",
                "label": "keyboard-recorder",
                "options": {"command": [sys.executable, "-u", "-c", program, log]},
            }
        }
        session = api(
            "session.create",
            {
                "label": "keyboard-" + uuid.uuid4().hex[:6],
                "initial_windows": [{"window_label": "recording", "layout": layout}],
            },
        )["session_id"]
        master, slave, before, _ = open_terminal(120, 20)
        process = None
        try:
            process = subprocess.Popen(
                [
                    args.binary,
                    "--socket",
                    args.socket,
                    "--session",
                    session,
                    "--preview",
                    "text",
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=controlling_terminal,
                env={**os.environ, "TERM": "xterm-256color"},
            )
            screen = Screen(120, 20)
            output = bytearray()

            def pump():
                while select.select([master], [], [], 0.02)[0]:
                    chunk = os.read(master, 65536)
                    output.extend(chunk)
                    screen.feed(chunk)
                assert process.poll() is None, "\n".join(screen.lines())

            def wait(predicate, message):
                wait_until(predicate, lambda: message + "\n" + "\n".join(screen.lines()), pump)

            def visible(text):
                return text in "\n".join(screen.lines())

            def send(data):
                os.write(master, data)

            def recorded():
                if not os.path.exists(log):
                    return b""
                with open(log, "rb") as source:
                    return source.read()

            wait(lambda: visible("recording") and visible("Tabs"), "browser ready")
            send(b"\r")
            wait(
                lambda: visible("KITTY_1_READY") and not visible("Detach from a block with"),
                "attach to keyboard-recorder",
            )
            wait(lambda: b"\x1b[>1u" in output, "outer TTY pushed Kitty flags 1")

            # Alt+s in Kitty mode arrives unchanged
            start = len(recorded())
            send(b"\x1b[115;3u")
            wait(
                lambda: recorded()[start:] == b"\x1b[115;3u",
                f"expected Alt+s CSI-u, got {recorded()[start:]!r}",
            )

            # Transition to flags 31 -> in-place update CSI =31;1u
            mark = len(output)
            send(b"A")
            wait(lambda: visible("KITTY_ALL_READY"), "Kitty flags 31 enabled")
            wait(lambda: b"\x1b[=31;1u" in output[mark:], "outer TTY updated Kitty flags to 31")

            # Kitty Ctrl+B (with release + modifier-only release) + Kitty ? opens help and suspends Kitty mode
            mark = len(output)
            send(b"\x1b[98;5:1u\x1b[98;5:3u\x1b[57442;1:3u\x1b[47:63;2:1;63u")
            wait(lambda: visible("Shortcut help"), "Kitty chord opens help")
            wait(lambda: b"\x1b[<u" in output[mark:], "help suspends Kitty mode")

            # Closing help with legacy q restores live terminal and re-pushes flags 31
            mark = len(output)
            send(b"q")
            wait(
                lambda: visible("KITTY_ALL_READY") and not visible("Shortcut help"),
                "help closes",
            )
            wait(lambda: b"\x1b[>31u" in output[mark:], "closing help re-pushes Kitty flags 31")

            # Kitty Ctrl+B > Ctrl+B forwards \x1b[98;5u (not 0x02)
            start = len(recorded())
            send(b"\x1b[98;5u\x1b[98;5:3u\x1b[98;5u")
            wait(
                lambda: recorded()[start:] == b"\x1b[98;5u",
                f"expected Kitty send_prefix \\x1b[98;5u, got {recorded()[start:]!r}",
            )

            # Pop to flags 1 -> CSI =1;1u
            mark = len(output)
            send(b"P")
            wait(lambda: visible("KITTY_POP1_READY"), "popped to flags 1")
            wait(lambda: b"\x1b[=1;1u" in output[mark:], "outer TTY updated Kitty flags to 1")

            # Pop to 0 -> CSI <u
            mark = len(output)
            send(b"Z")
            wait(lambda: visible("KITTY_OFF_READY"), "popped to flags 0")
            wait(lambda: b"\x1b[<u" in output[mark:], "outer TTY popped Kitty mode")

            # Re-enable flags 1, then detach with Kitty Ctrl+B d -> returns to browser and pops Kitty mode
            mark = len(output)
            send(b"R")
            wait(lambda: visible("KITTY_REENABLED"), "re-enabled flags 1")
            wait(lambda: b"\x1b[>1u" in output[mark:], "outer TTY pushed Kitty flags 1 again")
            mark = len(output)
            send(b"\x1b[98;5u\x1b[98;5:3u\x1b[100u")
            wait(lambda: visible("Detach from a block with"), "Kitty Ctrl+B d detaches to browser")
            wait(lambda: b"\x1b[<u" in output[mark:], "detach pops Kitty mode")

            send(b"q")
            process.wait(timeout=5)
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == before
            print("PASS: Kitty keyboard protocol sync, help suspend/resume, shortcuts, send_prefix, and detach cleanup")
        finally:
            if process is not None and process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)
            api("session.destroy", {"session_id": session})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--socket", required=True)
    parser.add_argument("--binary", default="target/debug/rex-attach")
    run(parser.parse_args())
