#!/usr/bin/env python3
"""Drives the interactive browser through a real pseudo-terminal (Unix only).

Unit tests cover the UI's logic and drawing. This covers the parts they cannot:
switching the terminal to raw mode, reading keys, and putting everything back.

Usage: ci/tui_smoke.py path/to/sizehound directory
"""

import fcntl
import os
import pty
import select
import struct
import sys
import termios
import time


def main() -> None:
    binary, directory = sys.argv[1:3]
    pid, fd = pty.fork()
    if pid == 0:
        os.environ["TERM"] = "xterm-256color"
        os.execv(binary, [binary, directory])
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))

    seen = b""

    def read_until(text: str, seconds: float = 20) -> None:
        nonlocal seen
        deadline = time.monotonic() + seconds
        while text.encode() not in seen:
            if time.monotonic() > deadline:
                sys.exit(f"timed out waiting for {text!r}; got:\n{seen.decode(errors='replace')}")
            if select.select([fd], [], [], 0.2)[0]:
                try:
                    seen += os.read(fd, 65536)
                except OSError:  # the program exited
                    break
        assert text.encode() in seen, f"{text!r} never appeared"
        seen = seen[seen.index(text.encode()) + len(text) :]

    read_until("directory walk")
    read_until("quit")
    os.write(fd, b"/")
    read_until("go to folder")
    os.write(fd, b"cargo.toml")
    read_until("match")
    os.write(fd, b"\x1b")
    time.sleep(0.5)
    os.write(fd, b"?")
    read_until("never changes or deletes")
    os.write(fd, b"x")
    time.sleep(0.2)
    os.write(fd, b"q")
    read_until("\x1b[?1049l")  # back on the normal screen
    _, status = os.waitpid(pid, 0)
    code = os.waitstatus_to_exitcode(status)
    print(f"browser ran and exited with status {code}")
    sys.exit(code)


main()
