# ADR-0001: Incremental text injection for continuous dictation

- **Status:** Accepted (M0)
- **Scope:** How Avoxado puts revised text into the focused window while
  the microphone stays live, without fighting the user's own typing, and
  how the existing batch "single paste" path stays untouched.

## Context

Today Avoxado injects text exactly twice: once per offline utterance
(`Controller::stop`) and once per endpoint-closed sentence of a streaming
session (`drain_audio`). Both are *append-only*: `Typer::type_text` types
or pastes whole strings, and nothing remembers what landed where. That is
fine for batch mode and it stays exactly as it is.

Continuous dictation needs something new: while the user keeps talking,
the text already shown in the target window must be **corrected in
place** as better hypotheses arrive, then frozen. That means Avoxado
becomes an editor of its own output, in a window it cannot read, on three
platforms, next to whatever the user is typing.

Two hard facts shape everything:

1. **Avoxado cannot read the target.** There is no portable way to ask
   another process "what does your focused field contain, and where is
   its caret?" (Accessibility APIs can, per-app, with quirks — that is a
   Tier-1 upgrade below, not the baseline.) So the design is an *open
   loop*: we know exactly what we injected and where we believe the caret
   is; we never verify against the app's ground truth.
2. **The user can type at any moment.** If they move the caret or delete
   while our tentative tail is on screen, any correction we emit lands on
   *their* characters. The only safe response to observed human input is
   to stop revising, immediately, before the next synthetic event.

## Decision

### 1. Model the target as `committed_prefix + tentative_tail`

```
[ ... committed_prefix ... | tentative_tail ...]
                              ^ revision boundary
```

- `committed_prefix` is everything injected before the last commit
  boundary. It is immutable and monotonic: it only grows, at an endpoint.
- `tentative_tail` is revisable. Every partial hypothesis maps to a
  rewrite of the tail, computed by the diff engine (new `avoxado-draft`
  crate, pure and property-tested).
- Invariant (asserted by fuzz tests): `committed + tentative == model's
  current best hypothesis`, and `committed` never shrinks.
- At each endpoint (VAD/engine silence decision) the tail is finalized —
  Tier B refine + punctuation may still rewrite it once, atomically — and
  the revision boundary moves past it. Emitted text never crosses the
  boundary again.

### 2. A capability-probed tier ladder, best available wins

At session start (and after re-anchors), a per-target probe picks the
highest tier the platform supports. Probe results are cached per target
identity (window class / executable / app bundle id) and persisted so the
second dictation into the same app skips the ceremony.

| Tier | Mechanism | Atomicity | Status in this plan |
|---|---|---|---|
| **T1** | Native text services: TSF composition (Windows), `kAXSelectedTextAttribute` settable (macOS), IBus/Fcitx5 engine preedit+commit or AT-SPI2 `EditableText.replaceText` (Linux), Wayland `input-method-v2` | True atomic replace, undo-friendly, IME-coherent | M3, one platform first (macOS `AXTextArea`; Linux AT-SPI as opportunistic probe-only upgrade). Never required: absent → lower tier |
| **T2** | Select-and-replace: `Shift+Left × n`, then type the new tail | One selection + one type; selection is visible | M3 (needs arrow keys in the uinput keymap — small extension) |
| **T3** | Backspace-and-retype: `Backspace × n` (n = grapheme count of old tail), then type the new tail | Linear, universally understood | **The default revision tier on Linux from M3** — `tap(Backspace)` already exists |
| **T4** | Clipboard: save clipboard → set tail → synthetic paste → restore clipboard, with history-exclusion hints (`org.nspasteboard.ConcealedType` on macOS; `ExcludeClipboardContentFromMonitorProcessing` + `CanIncludeInClipboardHistory` on Windows) | One paste | Fallback for tails the keymap cannot type (non-ASCII on Linux), with save/restore added to today's raw `wl-copy`/`xclip`/`xsel` path |
| **T5** | Append-only safe mode: only finalized segments are typed; partials render in the HUD (the existing pill / live panel), never the target | Append only | **Default for unknown or fragile targets, and for M2** |

Escalation order is `T1 → T2 → T3 → T4 → T5` per target; degradation is
automatic and sticky (one failed revision drops the target down a tier
for the rest of the session and logs why — visible in the diagnostics
readout, never a silent retry loop).

Target classes that start at **T5 regardless of probe**: terminals
(readline eats both backspaces and selections semantically), password
fields, and anything the probe cannot classify.

### 3. Lengths are measured in grapheme clusters, emitted per platform unit

- The diff engine measures in **grapheme clusters** (Unicode UAX #29) —
  that is the user-visible unit on every platform.
- Each tier converts clusters to its own emission unit: Linux uinput
  backspace ≈ one grapheme in text fields but one *column* in terminals
  (a reason terminals stay on T5); Windows/macOS Unicode events are
  UTF-16 code units, so a surrogate pair or ZWJ sequence maps to two
  events but still one cluster in our accounting.
- No byte counts anywhere. `avoxado-draft` never accepts a `&[u8]`.

### 4. Yield rules: the human always wins

The session already owns a trigger watcher; `avoxado-keywatch`'s
per-device evdev loop (and `GetAsyncKeyState` / `CGEventSource` polling
elsewhere) is extended into an **any-key watcher** that observes user
keystrokes during an active dictation. Synthetic events from Avoxado's
own virtual device are excluded by device identity — uinput devices are
visible on the evdev bus, so the watcher filters by name/`input_id`,
not by heuristics.

On **user keystroke** (any key that is not Avoxado's own): finalize the
tail as it currently stands — type nothing, revise nothing — commit the
boundary at the caret, and drop the session to T5 append-only. The tail
is never deleted after human input, in any code path. This is an
invariant with a fuzz test, not a convention.

On **focus change or user selection movement**: re-anchor. The probe
re-runs; on failure the session continues in T5. A target that cannot be
re-anchored gets finalize-and-stop: the tail is committed, and revision
mode suspends until the user re-triggers.

On **endpoint**: commit boundary advances. On **session end**: tail is
finalized (Tier B) and committed; zero tentative text survives the
session.

### 5. Undo coalescing is tier-dependent, stated honestly

- T1 gives real coalescing (a TSF composition or an AT-SPI replace is
  one undo step in well-behaved apps).
- T2–T3 produce undo steps per synthetic event; granularity of a single
  `Ctrl+Z` is the application's choice and cannot be forced.
- The design therefore minimizes undo pressure instead of promising to
  control it: partial churn only ever rewrites the tail, and finals are
  one typed string per utterance. "One `Ctrl+Z` reverts an utterance"
  holds on T1 targets and is best-effort elsewhere; the diagnostics
  panel says which tier a session used, so support questions have data.

### 6. IME, RTL, contenteditable, Electron

- **IME**: on T1 (TSF, IBus) Avoxado's text participates in the same
  composition machinery the app already uses. On keystroke tiers, an
  active IME sees our synthetic keys like any keyboard — Unicode-tier
  injection (Windows `KEYEVENTF_UNICODE`, macOS Unicode CGEvents,
  Linux clipboard paste) bypasses layout mapping entirely, which is
  what today's paste fallback already does. CJK appends are therefore
  safe; CJK *revisions* stay on T1/T4 tiers, never keystroke tiers.
- **RTL**: insertion and backspace follow the caret, which is
  direction-agnostic at the event level. The diff engine works on
  grapheme clusters, direction-neutral. Rendering in the HUD mirrors the
  text's own directionality.
- **contenteditable/Electron**: indistinguishable from a plain text
  field at the event tier — no special handling below T1. AT-SPI probes
  into Chromium require the app's accessibility bridge enabled; the
  probe records "AT-SPI: refused" and the ladder degrades. No workaround
  code until M3 evidence demands it.

## Consequences

- `avoxado-core` gains `SynthKey` variants (`ArrowLeft`, modifiers) and a
  `Revision`-shaped extension to `Typer` (probe + `replace_tail`), with a
  default implementation that degrades to T5 — the existing
  `UnreachableTyper` pattern repeats itself.
- `avoxado-typer` grows save/restore clipboard semantics and exclusion
  hints (fixes a real defect today: the paste path silently destroys the
  user's clipboard).
- The diff engine lives in its own pure crate (`avoxado-draft`) so the
  invariant (`committed + tentative == hypothesis`; monotonic commits;
  "never delete human characters") is property/fuzz-testable without any
  platform stub.
- New telemetry: per-session tier, per-revision latency, rewrites per
  committed character ("flicker") — the acceptance metric — comes for
  free from the diff engine's counters.
- Batch mode is untouched: every new behavior hangs off the
  continuous-dictation feature flag and a per-session mode, never off
  `Controller::stop`.

## Rejected alternatives

- **X11/XTest + window-manager caret heuristics as a Linux T1.** XWayland
  only, dead per-app under native Wayland, and caret guessing is exactly
  the clever heuristic this project avoids. uinput keystroke tiers are
  compositor-agnostic; native-T1 on Linux belongs to IBus/Fcitx5 or
  AT-SPI, which already speak per-app.
- **Reading the target back via OCR/screenshot to close the open loop.**
  Fragile, slow, privacy-hostile. The open loop is bounded by the yield
  rules instead.
- **`wtype`/`ydotool` as new Linux dependencies.** They wrap the same
  uinput device we already create, add a daemon or Wayland-protocol
  dependency, and cannot express Shift+Left selections more cheaply than
  our own keymap extension. Rejected in favor of extending
  `avoxado-typer`.
- **Deprecating append-only.** No: T5 remains the permanent default for
  unknown targets and the M2 milestone. Revision is a capability, not an
  assumption.
