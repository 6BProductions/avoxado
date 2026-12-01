#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Mock, the bring-your-own test plug-in.

Plainest possible demonstration that both lanes of the wire protocol
work end to end:

- the audio lane receives capture chunks and sends them back untouched,
  so recording behaves exactly as without the plug-in;
- the text lane appends a marker (and the utterance number) to what was
  recognized, so the effect is visible in any application you dictate
  into;
- everything notable is written to standard error, which the app
  forwards to its log;
- a session reset clears the counter, which makes the reset observable.

Protocol (PLUGINS.md): one JSON document per line on standard input in,
one per line on standard output out, strictly in order.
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


def log(message):
    """Standard error lands in the app's log, prefixed by the host."""
    print(message, file=sys.stderr, flush=True)


def main():
    marker = "[mock]"
    utterances = 0
    chunks = 0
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
            marker = message.get("settings", {}).get("marker", "[mock]")
            log(f"mock ready, marker={marker!r}, language={message.get('context', {}).get('language')}")
            send({"op": "ready"})
        elif op == "audio":
            # Echo the chunk back exactly as received: recording must
            # sound no different with the plug-in on.
            chunks += 1
            if chunks == 1:
                log("first audio chunk seen; echoing every chunk untouched")
            send({"op": "audio", "samples": message.get("samples", [])})
        elif op == "text":
            text = message.get("text", "")
            if text:
                utterances += 1
                text = f"{text} {marker} #{utterances}"
                log(f"utterance #{utterances} marked")
            # Empty text stays empty: nothing to improve is nothing to send.
            send({"op": "text", "text": text})
        elif op == "reset":
            log(f"session reset (saw {chunks} chunks, {utterances} utterances)")
            utterances = 0
            chunks = 0
            send({"op": "ok"})
        else:
            send({"op": "error", "message": f"unknown op {op!r}"})


if __name__ == "__main__":
    main()
