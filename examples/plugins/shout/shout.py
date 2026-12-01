#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Shout, the sample Avoxado plug-in.

Rewrites recognized text before it is typed: shouted, or capitalised.
Deliberately tiny — it is the reference for the wire protocol, not a
showcase of text processing.

Protocol (PLUGINS.md): the host sends one JSON document per line on
standard input; the plug-in answers with one JSON document per line on
standard output. Requests and replies are strictly in order. Anything
the plug-in prints on standard error lands in the app's log.
"""

import json
import sys

PROTOCOL = 1


def send(message):
    """Write one reply document. A failed write means the host is gone."""
    try:
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()
    except BrokenPipeError:
        raise SystemExit(0)


def shout(text, settings):
    """The whole feature: shout the text, per the chosen settings."""
    if not text:
        return text
    style = settings.get("style", "upper")
    shouted = text.upper() if style == "upper" else text.title()
    if settings.get("exclaim", True):
        shouted += "!"
    return shouted


def main():
    settings = {}
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except ValueError:
            send({"op": "error", "message": "that line was not JSON"})
            continue
        op = message.get("op")
        if op == "init":
            if message.get("protocol") != PROTOCOL:
                send({"op": "error", "message": f"this plug-in speaks protocol {PROTOCOL}"})
                return
            settings = message.get("settings", {})
            send({"op": "ready"})
        elif op == "text":
            send({"op": "text", "text": shout(message.get("text", ""), settings)})
        elif op == "reset":
            send({"op": "ok"})
        else:
            send({"op": "error", "message": f"unknown op {op!r}"})


if __name__ == "__main__":
    main()
