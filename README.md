<div align="center">

<img src="assets/icons/avoxado-app-256.png" width="120" alt="Avoxado — a smiling purple avocado"/>

# Avoxado

**Voice dictation — speech in, typed text out. Fully on-device.**

One lightweight Rust binary: whisper.cpp is compiled *into* the executable,
models are drop-in folders, and the GUI is pure Rust with no toolkit
dependencies.

[![CI](https://github.com/6BProductions/avoxado/actions/workflows/ci.yml/badge.svg)](https://github.com/6BProductions/avoxado/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/6BProductions/avoxado?style=flat-square&display_name=tag)](https://github.com/6BProductions/avoxado/releases)
[![License](https://img.shields.io/badge/license-AGPL_v3-blue?style=flat-square)](LICENSE-AGPL)
[![Platform](https://img.shields.io/badge/platform-Linux_%7C_macOS_%7C_Windows-4c4b73?style=flat-square)](#supported-model-layouts)

[**Download**](https://github.com/6BProductions/avoxado/releases/latest) · [Plug-in guide](PLUGINS.md) · [Issues](https://github.com/6BProductions/avoxado/issues) · [Donate on Liberapay](https://liberapay.com/6bproductions/donate)

</div>

> **Status:** Linux (X11 + Wayland) is the supported platform today.
> macOS and Windows builds are produced by CI as previews.

## What it does

- Dictate from the recording button, your configured hotkey, or the system
  tray. Avoxado types the result into the focused app.
- Models are **folders**: drop one into the models directory (or download a
  curated one in the GUI) and it is identified, registered, and swappable
  at runtime — no restart, no manifests needed.
- Speech never leaves the machine. Downloads are checksum-verified against
  the source API before install; nothing is hardcoded.

## Quick start — no privileges needed

Take the packaged binary from the latest GitHub release (nothing to
compile, no headers, no groups):

```sh
tar -xzf avoxado-*.tar.gz && chmod +x avoxado
./avoxado gui        # open the main chassis
```

On first launch the app opens a short walkthrough: what it does, a
suggested first model, a microphone check and the shortcut. Its last
page offers **Do not show this on launch**; the same switch is in
Settings.

First run: **menu → Models → Download** a curated model, **Settings →
Microphone** pick your input (live meter shows which device hears you),
then record from the chassis. Recognized text is typed into the focused
app. Open **History** from the live transcript panel to search, sort,
copy, or edit previous transcripts. **Clear history** asks for confirmation.

In **Settings → General → Recording hotkey**, choose a mode and select
**Apply**.

- **Toggle** registers F5 by default on COSMIC and GNOME. Press once to
  start and again to stop. On other desktops you can bind `./avoxado toggle`
  through their keyboard settings.
- **Hold to talk** records from key down until key up. Global hold requires
  access to a Linux keyboard device. Choose **F5** for hold while Avoxado
  has focus when global hold is unavailable.
- **System tray** left-click starts or stops recording. The right-click
  menu also offers **Start recording** and **Stop recording**.

While the window is hidden (in the tray or minimized), a finished
recording raises a desktop notification with the recognized text, so a
dictation that went somewhere you cannot see is never silent — failures
(no speech, refused typing, silent mic) surface the same way. One
notification per recording; clicking it brings Avoxado back. The
headless daemon raises the same failure notifications. Toggle in
**Settings → General → Notifications**.

Alongside typing, each finished recording can be copied to the
clipboard in full (**Settings → General → Output**) — the paste-able
escape hatch for a focused window that cannot take the paste itself.

### Live dictation (experimental)

**Settings → General → Dictate live** replaces record-then-type with a
live session: text appears in the transcript panel while you speak, and
each sentence is typed the moment you pause. It works with the live
Zipformer, Moonshine and Whisper models; install **Silero VAD** (Models)
for crisp sentence endings. Linux only for now — the other platforms'
builds do not include the ONNX lane it needs.

Text is only ever appended. A second switch, **Correct text in place**
(off by default), additionally rewrites the words you are still saying
as the recognizer settles, and turns itself off the moment you type or
click.

**Building from source** (maintainers only — users never need this):

```sh
sudo apt install libasound2-dev     # ALSA headers, build-time only
cargo run --features mic -- gui
```

## CLI

```sh
cargo run --features mic -- -- --model tiny-en transcribe speech.wav
cargo run -- models        # registry: detected models + kinds
cargo run -- status        # paths, config, socket
cargo run -- config        # effective configuration
```

(No verb = headless daemon; `--features mic` wherever the microphone is
used. The tree builds on machines without ALSA headers — mic capture is a
cargo feature by design.)

## Supported model layouts

| Folder contents | Detected as |
|---|---|
| `ggml-*.bin` (single) | whisper.cpp GGML |
| `encoder-*/decoder-*/joiner-*` + `tokens.txt` | streaming Zipformer (ONNX engine) |
| `model.int8.onnx` + `tokens.txt` | offline transducer, SenseVoice (ONNX engine) |
| `encoder.onnx` + `decoder.onnx` | Whisper ONNX — not yet |
| anything else | loud error + `model.toml` escape hatch |

A `model.toml` in the folder overrides detection (`name`, `kind`,
`language`).

## Architecture

One binary, many surfaces: the session controller owns capture, the
transcriber, and the typer on its own thread; the GUI, CLI verbs, and
the tray/switchboard talk to it via commands and an event stream.
The GUI is immediate-mode egui with a theme engine — no toolkit
dependencies beyond the window.

## Plug-ins

Beyond the built-in `audio-cleanup` and `text-cleanup`, you can bring your
own: drop a folder with a `plugin.toml` and an executable into the app's
plug-ins directory, press Rescan, and it runs as its own process — in any
language — rewriting audio or text. A broken plug-in costs itself, never
dictation. The authoring guide and wire protocol:
[PLUGINS.md](PLUGINS.md); the sample: `examples/plugins/shout/`.

## No warranty

Avoxado is provided "as is", without warranty of any kind, express or
implied, including but not limited to the warranties of merchantability,
fitness for a particular purpose and non-infringement. To the maximum
extent permitted by law, the authors and copyright holders accept no
liability for any claim, damages or other liability arising from, out of
or in connection with the software or the use of it — the disclaimer of
[LICENSE-AGPL](LICENSE-AGPL) §§15–16.

Speech recognition is never perfect. Misrecognized words can and do end
up in your documents. Review anything Avoxado types before you send,
publish or rely on it, and do not use it for work where a mistake carries
serious consequences without checking the output yourself.

Speech models are third-party content downloaded from external hosts. The
checksum verification protects you against corrupted or tampered
downloads; it does not make those models ours, and each model keeps its
own license.

Avoxado is an independent project. It is not affiliated with, endorsed by
or connected to OpenAI, whisper.cpp, or any other speech or dictation
project; their names are used only to describe compatible file formats.

## Support

If Avoxado saves your wrists, donations keep the work going:
[Liberapay](https://liberapay.com/6bproductions/donate).

## License

**AGPL-3.0-or-later** — see [LICENSE-AGPL](LICENSE-AGPL).

**Plug-ins are not covered by the AGPL.** Brought plug-ins ("bring your own
module") are separate programs: each runs in its **own process** and
communicates with Avoxado only through the documented external plug-in
interface — the `plugin.toml` manifest and the JSON protocol of
[PLUGINS.md](PLUGINS.md). Talking across that interface, like an editor
talking to a language server, does not make a plug-in part of Avoxado or a
work based on it, so plug-in authors keep their own copyright and choose
their own terms, including proprietary ones. The plug-ins compiled into
Avoxado itself (`audio-cleanup`, `text-cleanup`) have no such boundary:
they are part of the single AGPL work, like everything else in this
repository.
