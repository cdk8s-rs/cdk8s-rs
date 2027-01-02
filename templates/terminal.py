#!/usr/bin/env python3
"""Runs a command in a terminal, and answers its question "Project name".

Usage: terminal.py <answer>... -- <command>...

Each answer is typed when the question is there. The answer ^C interrupts.
The output of the command is printed without the codes of the terminal. The
exit status is the one of the command, 128 and the signal if one stopped it, or
124 when the questions and the answers do not match.

It needs a Unix system: Python has no terminal for Windows.
"""

import os
import pty
import re
import select
import signal
import sys
import time

TIMEOUT = 60  # seconds, for the whole command
QUIET = 0.3  # seconds without output: the question is complete


def main():
    separator = sys.argv.index("--")
    answers, command = sys.argv[1:separator], sys.argv[separator + 1 :]

    pid, terminal = pty.fork()
    if pid == 0:
        # A shell that runs this script in the background ignores Ctrl-C for it.
        signal.signal(signal.SIGINT, signal.SIG_DFL)
        os.execvp(command[0], command)

    output = b""
    asked = 0  # where to look for the next question
    mismatch = None
    end = time.monotonic() + TIMEOUT
    while True:
        if time.monotonic() > end:
            os.kill(pid, signal.SIGKILL)
            mismatch = "the command did not finish: one question too many?"
            break
        if select.select([terminal], [], [], QUIET)[0]:
            try:
                data = os.read(terminal, 65536)
            except OSError:  # how Linux says that the command has finished
                break
            if not data:
                break
            output += data
        elif answers and b"Project name" in output[asked:]:
            asked = len(output)
            answer = answers.pop(0)
            os.write(terminal, b"\x03" if answer == "^C" else answer.encode() + b"\r")

    status = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    text = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", output.decode(errors="replace"))
    print("\n".join(line for line in re.split(r"[\r\n]+", text) if line.strip()))
    if answers and mismatch is None:
        mismatch = f"the command finished before these answers: {answers}"
    if mismatch:
        print(f"terminal.py: {mismatch}")
        return 124
    return 128 - status if status < 0 else status


sys.exit(main())
