# Capability probe report — incremental injection per OS

M0 deliverable. This report fixes **what the runtime capability probe must
determine** on each OS, records what was verified by hand today, and
defines what M1's `avoxado doctor` (extended with a `--caps` section) will
re-derive automatically at run time. Nothing here is trusted from memory:
every row says how it was verified and on what date, or is marked
**pending** until a real probe run backs it.

Today's tiers (from ADR-0001): T1 native text service · T2 select-and-
replace · T3 backspace-and-retype · T4 clipboard-paste of the tail ·
T5 append-only + HUD.

---

## Linux (verified 2026-12-03, this workstation)

Session: COSMIC (compositor `cosmic-comp`), `XDG_SESSION_TYPE=wayland`,
Xwayland present. Desktop processes observed via `ps`; bus names via
`busctl --user list`.

| Probe item | Result | Evidence | Effect on tier ladder |
|---|---|---|---|
| `/dev/uinput` writable | Present; user **not** in `input`/`uinput` group; packaged udev rule `assets/udev/60-avoxado.rules` grants `uaccess` | `ls /dev/uinput`; `groups` | Gate for T2/T3/T4 keystrokes; failure → T5 + the exact fix in the error (today's behavior, unchanged) |
| Xwayland running | Yes | `ps` | Irrelevant by design: uinput works under both X11 and Wayland; no XTest dependency added |
| IBus | Installed, bus name `org.freedesktop.IBus` **activatable**, daemon **not running** | `busctl --user list` | T1-IBus unavailable on this desktop → no T1 today; probe re-checks at session start (activatable ≠ active input context) |
| Fcitx5 | Not installed | `command -v fcitx5` (absent) | T1-Fcitx5 unavailable |
| AT-SPI2 | Runtime present (`/usr/libexec/at-spi-bus-launcher`), **not activated** on the session bus; `QT_ACCESSIBILITY=1` set | `busctl` grep; `env` | T1-AT-SPI is *opportunistic*: probe must (a) activate the bus lazily, (b) verify `EditableText` on the focused app, (c) fall back on refusal. GTK apps bridge via `atk-bridge`; Chromium/Electron need their a11y flag |
| Clipboard tooling | `wl-copy`/`xclip`/`xsel` chain already used by `avoxado-typer` (uinput.rs `set_clipboard`) | code | T4 available; **needs save/restore added** (today it clobbers the clipboard) |
| Wayland `input-method-v2` / `zwp_virtual_keyboard` | cosmic-comp: not probed for protocol globals today — **pending** | — | Only matters if we ever add a Wayland-native typer; uinput path is unaffected |

**Linux conclusion:** baseline revision tier on this desktop is **T3**
(backspace-and-retype via the existing virtual keyboard), T4 for
non-ASCII tails until the keymap is grapheme-complete, T5 for terminals.
T1 is probe-conditional only.

## Linux (procedure, all other desktops)

The probe runs the same checks and classifies:

- **GNOME (Wayland/X11):** IBus is typically *running* (GNOME's default
  IM); T1-IBus requires an engine registered in the user's IM context —
  writing a full IBus engine is a daemon-side component (separate
  process, D-Bus), evaluated only if M3 field data shows T3 churn is a
  real problem in GTK apps. AT-SPI: GNOME ships `atk-bridge` enabled →
  `EditableText.replaceText` often available on GTK fields; probe
  per-window.
- **KDE Plasma:** Fcitx5 is the common IM; IBus usually absent. Same
  ladder as COSMIC (T3 default).
- **Plain X11 sessions:** uinput unchanged; AT-SPI available for GNOME/GTK;
  XTest deliberately **not** adopted (see ADR-0001 rejected alternatives).

## Windows (pending — verify on a CI runner or test box)

| Probe item | How | Effect |
|---|---|---|
| UIPI privilege parity with foreground window | Attempted `SendInput` already reports count mismatch with a UIPI hint (`windows.rs` typer) | Gates all keystroke tiers; failure → T4/T5 |
| Clipboard history policy (`CanIncludeInClipboardHistory`, `ExcludeClipboardContentFromMonitorProcessing`) | Set formats on T4 clipboard writes; verify on Win10/11 with clipboard history enabled | T4 hygiene |
| TSF composition into focused app | Feasibility probe: `ITfThreadMgr` + focus doc — **per-app quirks are known to be severe** (terminals, Electron) | T1 only where probe passes; expected default is T3 |
| `GetAsyncKeyState` any-key watcher | Same polling loop as the existing hold watcher | Yield-to-human |

Windows expected default ladder: **T3 → T4**, T1 opportunistically.

## macOS (pending — verify on a CI runner or test box)

| Probe item | How | Effect |
|---|---|---|
| Accessibility permission | Existing preflight `CGPreflightPostEventAccess` (typer) + `CGRequest...` | Gates keystroke tiers (T2/T3/T4) |
| Input Monitoring permission | Existing `CGPreflightListenEventAccess` (keywatch) | Gates the any-key watcher → without it, no yield detection → T5 only (safety rule: no yield watcher ⇒ no revision) |
| `kAXSelectedTextAttribute` settable on focused element | `AXUIElementCopyAttributeValue` probe + trial `SetAttributeValue`; note `AXManualAccessibility` for Electron apps | T1 — expected to be the **best real T1 platform**, targeted first in M3 |
| Concealed clipboard (`org.nspasteboard.ConcealedType`) | Set on T4 writes | T4 hygiene |
| CGEventSource key-state watcher | Same polling loop as existing hold watcher | Yield-to-human |

macOS expected ladder: **T1 → T3 → T4**, T5 for unknown targets.

## Target classification (all platforms)

The probe tags each target with a class that seeds the tier and the
backspace-unit semantics:

- **Class `terminal`** (known terminal emulator lists + `TERM`-like window
  roles): start at T5. Rationale: columns, readline semantics, Enter-is-
  submit.
- **Class `secure`** (password fields where detectable): refuse revision;
  append-only finals only.
- **Class `normal`**: full ladder.
- Unknown class = `normal` for T3/T4 but with the sticky-degradation
  rule; after one unexplained failed revision the target drops to T5 for
  the session and the class is recorded in the probe cache for the next
  run.

## Accelerator / GPU probe (all platforms)

Feeds the model-requirement gating (design doc §6.5). One cached probe,
best-effort, no new dependencies — a subprocess plus sysctl/proc reads.
Result shape: `accelerator: cuda{vram_gb} | apple-silicon{unified_gb} |
any-gpu | cpu | unknown`.

| OS | Probe | Verified |
|---|---|---|
| Linux | `nvidia-smi --query-gpu=memory.total --format=csv` (present ⇒ CUDA + VRAM); `/sys/class/drm` or `lspci` for AMD/Intel ⇒ `any-gpu`; absent all ⇒ `cpu` | This workstation: no NVIDIA tooling observed — `cpu`/`any-gpu` expected (matches CPU-first catalog usage) |
| Windows | Same `nvidia-smi` call (ships with drivers); DXGI enumeration left out deliberately (heavy, unsafe deps) | pending |
| macOS | `arm64` + `sysctl hw.memsize` ⇒ `apple-silicon` with unified memory as VRAM; Intel Macs ⇒ `unknown` (Metal path exists but no ONNX lane needs it today) | pending |
| Probe failure | ⇒ `unknown`: GUI downgrades to advisory wording only, never hard-gates on unverified absence | — |

## What M1 must automate

`avoxado doctor` gains a capability section that runs the probe
above (without injecting) and prints: uinput grant status, running IM
daemons, AT-SPI activation + a non-destructive `EditableText` availability
check against the GUI's own window, clipboard toolchain, watcher
permissions (per OS), and the resulting tier for the current target
class. The same structure feeds the per-session probe cache
(`~/.local/share/avoxado/caps.json`), versioned so a schema change
invalidates stale entries.
