# Avoxado plug-ins — bring your own module

Avoxado extends through plug-ins in two ways:

- **Built-in plug-ins** are compiled into the app (`audio-cleanup`,
  `text-cleanup`). They ship enabled and are switched on the Plug-ins tab.
- **Brought plug-ins** ("bring your own module") are folders the user drops
  into the plug-ins directory. Each runs as its **own process** and speaks a
  small JSON protocol to the app, so a broken plug-in can never take
  dictation down with it. They can be written in any language — the shipped
  sample is a 90-line Python script.

## Installing

1. Open the Plug-ins tab and press **Open plug-ins folder**. The directory
   is `~/.local/share/avoxado/plugins` on Linux, the app's data directory
   elsewhere (always shown correctly by the button).
2. Drop a plug-in folder inside it. The repository ships two ready
   examples: `examples/plugins/shout/` (one lane, one enum setting) and
   `examples/plugins/mock/` (both lanes at once — echoes audio, marks text
   as `[mock] #1, [mock] #2, ...`, and logs what it sees).
3. Press **Rescan**. The plug-in joins the list, switched on. Its settings
   live beside the other plug-ins' in `~/.config/avoxado/plugins.toml`.

A folder that fails to load is never silently skipped: it is listed at the
bottom of the Plug-ins tab with the reason (missing manifest, wrong
permissions, a typo in `plugin.toml`, ...). Fix the folder and Rescan again.

## Authoring a plug-in

A plug-in is a folder whose name **is** the plug-in's id, containing a
`plugin.toml` and the executable `entry` points at:

```
shout/
├── plugin.toml
└── shout.py        # chmod +x on Linux/macOS
```

### `plugin.toml`

```toml
id = "shout"                      # [a-z0-9-], must match the folder name
name = "Shout"                    # shown on the Plug-ins tab
blurb = "Types your dictation in capitals."
version = "0.1.0"                 # optional, shown on the card
# premium = false                 # optional: requires a grant to run
provides = ["text"]               # "audio" and/or "text" — at least one
entry = "shout.py"                # path inside the folder, executable

[[settings]]                      # optional, in draw order on the tab
key = "style"                     # [a-z0-9_]; "enabled" is reserved
kind = "enum"                     # bool | int | float | text | enum
default = "upper"
label = "Style"
hint = "How the words are shouted."   # optional
options = ["upper", "title"]          # enum only
# min = 0.0  max = 1.0                # int/float only
```

Every key is checked at load: unknown keys, wrong defaults (a `bool`
setting whose default is `"yes"`), bounds out of order, and so on are all
reported on the tab with the fix in the message.

### The protocol

One JSON document per line on standard input (requests from the host) and
standard output (replies), strictly in order, UTF-8. The process starts in
the plug-in's own folder, with `AVOXADO_PLUGIN_DIR` set to its path.
Standard error goes to the app's log.

**Handshake** — the host sends `init` once:

```json
{"op":"init","protocol":1,"settings":{"enabled":true,"style":"upper"},
 "context":{"language":"en","models_dir":"/home/you/.local/share/avoxado/models"}}
```

The plug-in answers `{"op":"ready"}` — or, if it cannot honor this
protocol or refuses to run, `{"op":"error","message":"..."}` and its card
shows why. `settings` carries the user's stored value (or the declared
default) for every declared setting, plus the host-owned `enabled` switch.

**Text lane** — one request per recognized utterance, before it is typed:

```json
{"op":"text","text":"hello world"}
{"op":"text","text":"HELLO WORLD!"}     ← your reply
```

**Audio lane** — one request per capture chunk (f32, 16 kHz, mono):

```json
{"op":"audio","samples":[0.01,-0.02,...]}
{"op":"audio","samples":[...]}          ← your reply, same shape
```

Reply with exactly as many samples as you were sent. This lane runs on the
recording path: keep it fast (compiled languages preferred), or skip the
feature entirely.

**Session boundary** — when a new dictation session starts, the host sends
`{"op":"reset"}`; answer `{"op":"ok"}`. Use it to drop any state carried
between utterances.

**At any time** the plug-in may send `{"op":"log","message":"..."}`, which
lands in the log; printing to standard error does the same.

### Failure rules (what the app promises)

- Text the plug-in cannot improve goes out **unchanged**: on crash, hang
  (5 s for text, 1 s per audio chunk), or a nonsense answer, the host falls
  back to the input and keeps going.
- A dead process is restarted transparently on the next request. After 3
  consecutive failures the plug-in is switched off until you flip its
  switch (or change a setting), and its card shows the error.
- When the app closes, stdin is closed — the plug-in should exit when its
  input ends. Anything still alive is killed after 0.5 s.

### Settings on the tab

Every declared setting gets a row (toggle, dropdown, drag field, or text
field) on the plug-in's card, stored per plug-in in `plugins.toml`. A
stored value that no longer matches the declared kind (the plug-in changed
its schema) falls back to the declared default.

## Where things live

| Piece | Place |
| --- | --- |
| Manifest format + discovery | `crates/avoxado-core/src/plugin_external.rs` |
| Host: process, protocol, restarts | `src/plugins/external.rs` |
| Registry: built-in + brought | `src/plugins/mod.rs` |
| Sample plug-in | `examples/plugins/shout/` |
| Settings storage | `~/.config/avoxado/plugins.toml` (tolerant of anything) |

The design: built-in first, loadable later, process isolation over
dynamic linking. This document is the contract.

## Licensing

Avoxado is licensed **AGPL-3.0-or-later**. Brought plug-ins are **not**
covered by it: a plug-in is a separate program, running in its own process
and talking to Avoxado only across this document's documented interface, so
its author keeps every right and chooses any license — including
proprietary, including sold. The plug-ins compiled into Avoxado itself
(`audio-cleanup`, `text-cleanup`) are part of the app's single work and are
AGPL like the rest of the repository. The full statement is in the README
under "License & provenance".
