# Continuous dictation — design

Status: **M0–M4 implemented** (shipped in v0.5.67) · 2026-12-03 · Feature
flag: `continuous` (compiled into every build; off at runtime until the
user turns on "Dictate live"). What landed, and what did not, is recorded
in [§10](#10-status-as-shipped).
Companion documents: [ADR-0001](../adr/0001-incremental-injection-strategy.md)
(injection strategy), [LICENSES.md](../../LICENSES.md) (model/license
matrix), [capability probe report](../capability-probe.md).

## 1. Problem and goals

Avoxado records an utterance, transcribes it, types it once. Continuous
dictation instead keeps the microphone live and makes text *appear and
settle*: a first guess within a few hundred milliseconds, corrected in
place as better hypotheses arrive, finalized at each endpoint — in the
window the user is already working in.

Goals, in priority order:

1. **Never fight the user.** Their keystrokes, caret, selection and
   clipboard outrank every hypothesis Avoxado holds (ADR-0001 §4).
2. **Latency over accuracy for the live tail; accuracy over latency for
   the committed prefix.** Partials are cheap and revisable; finals are
   refined and immutable.
3. **Batch mode is untouchable.** Every new behavior hangs off the
   `continuous` cargo feature plus a runtime mode; the default build and
   the default session are byte-identical in behavior to today's.
4. Free software only, on-device only, no telemetry
   ([LICENSES.md](../../LICENSES.md) is the gate).

Non-goals: full-duplex conversation transcription, speaker
diarization, translation, cloud anything.

## 2. What already exists (this design adds, it does not rewrite)

Verified against the tree, 2026-12-03 (commit `e085e93`):

| Piece | Where | Note |
|---|---|---|
| `Transcriber` trait with `push → Transcript { finals, partial }` | `crates/avoxado-core/src/contract.rs:59` | The draft/final vocabulary exists |
| True chunked streaming Zipformer via sherpa `OnlineRecognizer`, persistent internal state, endpoint rules 1.2 s / 2.4 s / 20 s | `crates/avoxado-engine-sherpa/src/lib.rs:188-331` | Tier A engine, already loaded from catalog (`zipformer-live-en/fr/de/es`) |
| Mid-hold typing of endpoint finals + `CoreEvent::Partial` into the GUI | `src/session.rs:695-722` | Append-only continuous typing exists today |
| `Segmenter` trait (`SpeechStart/SpeechEnd/Level`) | `contract.rs:100` | Prepared seam, no impl yet |
| `ModelKind::Vad` + registry probe rule (`silero_vad.onnx`) | `contract.rs:28`, `crates/avoxado-models/src/probe.rs:95` | Catalog entry pending |
| Silero VAD + config fields (`min_speech_duration`, `min_silence_duration`, `max_speech_duration`, `window_size`) in the **vendored** `sherpa-onnx` 2.0.2 crate (`src/vad.rs`) | cargo registry | Zero new dependencies for VAD |
| English punctuation + casing CNN-BiLSTM `Punctuator` | `crates/avoxado-engine-sherpa/src/lib.rs:401` | Finals-only post-processor, already catalog-installed |
| sha256-pinned catalog downloads with HF cross-check | `src/catalog.rs:84-107, 529-642` | Model pinning requirement already met |
| uinput virtual keyboard (Linux), `SendInput` (Windows), CGEvent (macOS); clipboard paste fallback; `tap(Backspace)` | `crates/avoxado-typer/` | T3/T4/T5 mechanics |
| Trigger watchers (evdev per-device loops / `GetAsyncKeyState` / `CGEventSource`) | `crates/avoxado-keywatch/` | Extensible to an any-key watcher |
| HUD pill + live transcript panel (egui) | `src/gui/pill.rs`, `src/gui/live.rs` | Partial/committed display target |
| Unwired GUI settings `vad_sensitivity`, `silence_timeout_sec` | `src/gui/mod.rs:277` | Ready-made UI seam for VAD parameters |

## 3. Pipeline

```
mic ──▶ [A] capture ──▶ [B] VAD/segmentation ──▶ [C] Tier A draft ──▶ [D] stabilize ──▶ [E] diff ──▶ [F] inject
 16k f32     SPSC ring       Silero gating            streaming engine        LocalAgreement-2   tail      tier T1..T5
             20-40 ms        min-speech 200 ms        chunks 160-320 ms                          rewrite   (ADR-0001)
                             hangover 300-600 ms
                             forced split 15-25 s
                                 │ endpoint
                                 ▼
                             [G] Tier B refine: accurate model re-decode of the segment
                                 → punctuation/capitalization/ITN (finals only) → COMMIT
```

One thread keeps owning everything mutable (the existing
`avoxado-session` controller thread); the audio callback thread only
writes the ring. Backpressure: audio is never dropped — the session
degrades instead (skip the Tier B pass, enlarge Tier A chunks) and the
ring depth is surfaced as a metric.

### [A] Capture (M1)

- Today: cpal callback converts/resamples and `try_send`s ~16 ms `Vec`s
  over a bounded channel — the callback **allocates** on every fire
  (`capture.rs:194`), and overflow drops chunks (counted, surfaced).
- Change (inside `avoxado-audio`, same public `Capture` type): the
  callback writes resampled f32 frames into a **preallocated lock-free
  SPSC ring** (two `AtomicUsize` cursors, cache-line padded, power-of-two
  mask). The consumer — the session thread — pulls slices and hands the
  engine **160–320 ms chunks** (the Tier A cadence), so the callback
  never allocates, locks, or blocks. Overrun policy stays
  count-and-log (`tracing::warn!`, throttled); the counter keeps today's
  "N chunks dropped" honesty but now names *overrun* and reports ring
  depth alongside.
- 20–40 ms framing happens at the ring's consumer edge (slicing), not
  in the callback.

### [B] VAD / segmentation (M1/M2)

New `SileroVad` implementing `avoxado_core::Segmenter` over the vendored
`VoiceActivityDetector` (`sherpa-onnx/src/vad.rs`), loaded from a
catalog-installed `models/.vad/silero-vad` folder (hidden aux dir, same
pattern as `.punct/punct-en`). Mapping of spec constants to the API:

| Spec | `SileroVadModelConfig` | Default |
|---|---|---|
| reject silence (kill hallucinations, gate CPU) | `threshold` (preset) | 0.5; GUI `vad_sensitivity` presets 1/2/3 map to 0.6/0.5/0.35 |
| min speech 200 ms | `min_speech_duration` | 0.2 |
| hangover 300–600 ms | `min_silence_duration` | 0.4 (GUI `silence_timeout_sec` clamps this when the user sets it) |
| forced split 15–25 s | `max_speech_duration` | 20.0 |
| frame 20–40 ms | `window_size` | 512 samples (32 ms @16 kHz) |

Roles: (1) gate — chunks below the speech threshold still reach Tier A
engines that keep their own state (silence is information), but **do not**
trigger CPU-heavy decode in the windowed fallback lane; (2) endpoint —
`SpeechEnd` is the commit trigger, working alongside the sherpa engine's
internal endpoint rules (whichever fires first wins; both are truthy
silence decisions); (3) forced split — `max_speech_duration` closes a
segment at a low-energy boundary. **Left context:** on a forced split the
last 250 ms of audio is prepended to the next segment's feed for the
refine pass, and for the streaming engine the stream simply continues —
only the refine slot needs explicit context carry.

### [C] Tier A — draft engine (M1/M2)

Contract extension in `avoxado-core` (object-safe, pattern of the
existing traits):

```rust
pub struct StreamCaps {
    pub true_streaming: bool, // persistent encoder cache, chunked decode
    pub word_ts: bool,        // word timestamps (future ITN alignment)
    pub languages: &'static [&'static str],
    pub sample_rate: u32,
}

pub struct Hypothesis {
    pub stable: Option<String>,    // agreed prefix (LocalAgreement-2)
    pub tentative: Option<String>, // revisable remainder
    pub finals: Vec<String>,       // endpoint-closed segments
    pub is_final: bool,            // an endpoint fired in this poll
}

pub trait StreamingBackend: Send {
    fn capabilities(&self) -> StreamCaps;
    fn accept_pcm(&mut self, samples: &[f32]);
    fn poll(&mut self) -> Hypothesis;
    fn reset(&mut self);
}
```

Adapters (each degrades to the batch path; none replaces `Transcriber`,
which stays the batch contract):

- **`ZipformerStream`** wraps the existing `StreamingTranscriber` — the
  true-streaming tier: persistent encoder state, greedy decode, chunked
  `accept_waveform`; its internal endpointing surfaces as
  `Hypothesis.is_final`. Stabilization composes in front of it (see [D]).
- **`WindowedStream`** (when no streaming zipformer is available): a
  sliding window (last ~8 s, 0.5 s left context) decoded on a stride of
  480–640 ms *on the session thread's budget*, LocalAgreement-2 across
  stride hypotheses. Two engines ride this lane, sharing all the window
  machinery: **Moonshine tiny/base** (sherpa `OfflineMoonshineModelConfig`,
  already in the vendored crate — the CPU latency pick, MIT-licensed
  English models only per [LICENSES.md](../../LICENSES.md)) and **whisper**
  (whisper-rs sliding window, `initial_prompt` seeded from the committed
  prefix — not used today). If the previous decode hasn't finished when
  the next stride falls due, the stride is skipped (backpressure rule:
  widen, never queue). RTF guard: `tiny`/`base` classes only on CPU.
- **`BatchStream`** wraps any offline `Transcriber` + the VAD: emits only
  `finals` at `SpeechEnd`; `stable`/`tentative` stay empty. This is the
  automatic degradation lane — with `continuous` on and a SenseVoice
  model active, behavior is today's batch mode with the commit-boundary
  bookkeeping, nothing more.

Engine construction stays in `build_engine` (the registry): it returns
`Box<dyn Transcriber>` today and gains a sibling that also returns
`Box<dyn StreamingBackend>` for streaming-capable kinds. Both borrow the
same loaded model; no double load.

### [D] Stabilization — LocalAgreement-2 (M1)

Lives in the new pure crate `avoxado-draft` (no I/O, no platform code):

- Input: consecutive raw partials.
- Output: `stable` = longest common prefix of the previous and current
  hypothesis, trimmed back to a word boundary; `tentative` = remainder.
- The stabilizer never invents text: `stable` is a prefix of every
  hypothesis seen since the last commit (invariant, property-tested).
- Partials are **never** punctuated or capitalized (churn); finals go
  through the refine pass.

### [E] Diff engine (M2) — `avoxado-draft::RevisionPlanner`

State: `committed_prefix` (immutable), `tentative_tail` (what we last
injected as the tail), incoming `(stable, tentative)` snapshots.
Output: a `Revision { backspaces: usize, insert: String }` computed as a
minimal grapheme-level rewrite of the tail (common-prefix trim; word-
boundary snapping is a measurable follow-up, not a v1 heuristic).

Invariants — each one a named property test, run in CI on every commit:

1. `committed + tentative == model's current best hypothesis`.
2. `committed` never shrinks; revisions never touch it.
3. A revision's backspace count never exceeds the grapheme count of the
   tail *we* injected since the last commit.
4. Concatenating applied revisions reproduces the hypothesis stream
   exactly (fuzz: random hypothesis sequences, random user typing
   interleaved ⇒ user characters are never in a revision's blast radius;
   user input forces a yield which freezes the tail before any revision
   fires).

Metrics out: per-revision latency, rewrites per committed char
("flicker" — the acceptance metric), tier used.

### [F] Injection (M2/M3)

Per ADR-0001. Mechanical summary:

- M2: **T5 only** — append-only typing of committed finals; partials are
  HUD-only. This is a strict behavior addition; legacy sessions never
  enter the revision path.
- M3: T3 (backspace-and-retype — `tap(Backspace)` exists; `SynthKey`
  grows `ArrowLeft` + a shift-modifier tap for T2), T4 with clipboard
  save/restore + concealment hints (fixes today's silent clipboard
  clobber on the paste path), then T1 per platform (macOS AX first).
- Yield: `avoxado-keywatch` gains an any-key watcher mode (same
  per-device evdev loops; filter Avoxado's own uinput device by name;
  `GetAsyncKeyState`/`CGEventSource` polling loops elsewhere) plus a
  pointer-button watcher — an alt-tab or a click into another window is
  the realistic focus-change signal under Wayland, where no global focus
  API exists. Yield ⇒ freeze tail, commit boundary, drop to T5; never
  delete characters the human may have typed.
- No yield watcher available (permissions missing) ⇒ revision disabled,
  T5 only. This is a hard rule, not a default.

### [G] Tier B — refine + finalize (M4)

- A second engine slot ("refiner"): an offline model (SenseVoice-Small or
  Parakeet TDT int8; same `Transcriber` contract, loaded alongside, only
  in continuous mode). On endpoint, the segment (plus 250 ms left
  context) is re-decoded by the refiner; the *better* of refiner vs
  Tier-A final wins by a simple length/ratio sanity check (wild
  divergence ⇒ keep Tier A, log it).
- Refine budget: if the endpoint-to-final deadline (≤400 ms) can't be met
  — measured, not assumed — the pass is skipped and the Tier-A final
  commits (backpressure degradation, surfaced in metrics).
- Punctuation/capitalization: the existing `Punctuator`, **finals only**
  (as today's text-cleanup plugin does on demand), moving from optional
  plugin to a standard refine step; ITN: SenseVoice `use_itn` already
  in the offline path; numeric ITN for English finals is a scoped
  post-step evaluated in M4, not before.
- Commit: the revision boundary advances past the finalized segment; the
  injector emits any T5 append delta; the tail (if any new speech began
  meanwhile) keeps revising against the new boundary.

## 4. Threading and ownership

Unchanged from today's model: one controller thread owns engines, VAD,
diff state, injector; commands in / events out via crossbeam; GUI/CLI/
tray/switchboard stay consumers. The audio callback thread's only new
duty is ring writes. Tier A decode is synchronous inside the session
loop like today's `push` (Zipformer chunk decode is ~1-3 ms CPU on the
small models — measured in M1 and enforced by the RTF metric); the
windowed lane's heavier decodes (whisper) are budgeted by the stride-skip
rule above. If measurements contradict this, the fallback is a dedicated
decode thread with an SPSC of prepared chunks — an implementation
contingency, not a design change.

Events: `CoreEvent::Partial { text }` grows a sibling
`PartialDraft { stable, tentative }` (GUI two-tone display; the
switchboard wire format, which drops partials today, gains the same
variant for streaming clients).

## 5. Latency instrumentation and budgets

Stage timestamps taken at: capture-read (t0 = ring consumer), VAD event,
`accept_pcm` return, `poll()` return (split encode/decode by the
backend), diff computed, injected (typer call returns). Rolling
p50/p95 per stage lives in the diagnostics readout (the GUI's latency
panel) and `tracing` at `debug`.

| Budget | Target |
|---|---|
| first partial (speech onset → HUD) | ≤ 300 ms |
| stable partial | ≤ 600 ms |
| final after endpoint | ≤ 400 ms |
| Tier A RTF on CPU (small tier) | ≤ 0.3 |
| flicker | measured, reported per session; regression-gated in M4 |

## 6. Configuration surface

`Config` gains a `continuous` section (strict schema, defaults off):
`enabled: bool`, `vad: {preset, silence_ms}`, `injection: {tier_max}`,
`refine: {model: option<name>}`. The GUI's existing (unwired)
`vad_sensitivity` / `silence_timeout_sec` controls bind to it instead of
dying in `App` memory. Feature flag: `continuous = ["dep:avoxado-draft"]`
(`sherpa` stays independent; without it, the windowed fallback lane
serves Tier A). Legacy/batch is the default mode — the flag flips the
controller into the continuous pipeline only when the user enables it.

## 6.5 Hardware-requirement gating UX (GPU modals)

Some models cannot run on this machine — Voxtral-Mini needs a CUDA GPU
with ≥9.5 GB VRAM, Kyutai's 2.6b is GPU-oriented, parakeet-mlx is
Apple-Silicon-only, and even CPU-runnable giants (whisper `large-v3`)
are unusably slow on modest hardware. The catalog already ships curated
models with metadata; it must say what a model **requires**, and the GUI
must say what this machine **has**, before a download wastes gigabytes
or an activation fails obscurely.

### Catalog schema

`assets/catalog.json` entries gain an optional `requirements` object
(additive — absent means "runs anywhere", so schema 1 survives):

```json
"requirements": {
  "accelerator": "cuda | metal | apple-silicon | any-gpu | cpu",
  "min_vram_gb": 10,
  "min_ram_gb": 16,
  "cpu_fallback": "ok | slow | none"
}
```

- `accelerator: "cpu"` (or absent object): no gating, no badge.
- `cpu_fallback: "none"`: hard gate — the engine cannot load the model
  on this machine (GPU-only lanes).
- `cpu_fallback: "slow"`: advisory gate — it will run, badly; warn, do
  not block.

### Capability detection

One probe, cached for the GUI session and by `doctor` (see
[capability probe report](../capability-probe.md) for per-OS methods):
Linux/Windows — `nvidia-smi --query-gpu=memory.total --format=csv`
subprocess (present ⇒ CUDA + VRAM), AMD/Intel GPUs reported as
`any-gpu` without VRAM guarantees; macOS — Apple-Silicon detection
(`arm64` + `hw.memsize` ⇒ unified memory counts as VRAM), else `metal`
unknown. Probe failure ⇒ `accelerator: unknown` ⇒ the GUI degrades to
advisory wording only ("requires a CUDA GPU with ≥10 GB — couldn't
verify this machine"). No new dependencies: a subprocess and sysctl
reads.

### UI patterns (following the existing GUI idioms)

1. **Card badges.** Models with requirements get a small-caps chip on
   the models grid — `GPU · 10 GB`, `Apple Silicon`, `CPU-slow` —
   rendered with the existing `caps_label` styling, before any click.
2. **Pre-download modal (hard gate).** Tapping Download on a
   hard-gated entry opens a themed modal using the same overlay pattern
   as `history::draw_clear_confirmation`: a title ("Needs a GPU"),
   a two-column needs-vs-have line ("needs CUDA ≥10 GB VRAM · this
   machine: none found"), one honest sentence ("The download would
   succeed; the model cannot run here."), and actions
   **[Pick another model]** / **[Close]**. No "download anyway" for
   hard gates — a pointless multi-GB download is a bug we can refuse.
3. **Pre-download confirm (advisory gate).** `cpu_fallback: "slow"`
   entries get a two-step confirm in the existing destructive-button
   pattern: first tap turns the button into "Download anyway? · will
   be very slow on this machine", second tap proceeds.
4. **Runtime failure is specific.** If a gated model somehow loads and
   the engine build fails, the existing `ModelFailed` event surfaces an
   error card with the same needs-vs-have sentence — never a bare log
   line.
5. **Presets respect the gates (M4).** The Latency/Balanced/Accuracy
   picker skips unmet entries and prints a one-line footnote ("2 models
   hidden — need a GPU; see Models"). The gating matcher is pure logic
   (`RequirementCheck::Unmet { reason }`), unit-tested independently of
   pixels.

GPU-lane models (Voxtral, Kyutai sidecars) are **not added to the
catalog** until both the sidecar backend and this gating UI exist — the
schema lands first, so their entries are born gated.

## 7. Milestones → reviewable patches

M0 is complete with this document set (license matrix, probe report,
ADR-0001, this design). Each patch below is independently revertible;
`continuous` stays default-off through M3.

| Patch | Milestone | Contents |
|---|---|---|
| PR-1 | M1 | `avoxado-audio`: SPSC ring, allocation-free callback, overrun/depth telemetry, consumer-side framing. Batch path re-runs on it (same observable behavior, CI matrix green) |
| PR-2 | M1 | `avoxado-draft`: LocalAgreement-2 stabilizer, grapheme diff, `RevisionPlanner`, property tests (asks: `proptest` dev-dep, `unicode-segmentation`) |
| PR-3 | M1 | `avoxado-core`: `StreamingBackend`/`Hypothesis` + `ZipformerStream`/`BatchStream` adapters; session continuous skeleton; `PartialDraft` event; HUD stable/tentative rendering; stage metrics. No injection change |
| PR-4 | M2 | `avoxado-engine-sherpa`: `SileroVad` `Segmenter`; catalog entry (`.vad` aux, sha-pinned); VAD-driven endpointing + forced split + left-context carry; `WindowedStream` fallback lane (whisper + **Moonshine `MoonshineOnnx` model kind**, English tiny/base per LICENSES.md scope guards); **catalog `requirements` schema + accelerator probe + model-card badges + GPU modal (§6.5)** |
| PR-5 | M2 | Injection: T5 append-only in continuous mode with commit boundaries; `Typer` revision API + degrade-to-T5 defaults; clipboard save/restore + concealment hints; feature flag wiring + GUI mode toggle; legacy path untouched |
| PR-6 | M3 | Linux T3 (+T2): keymap arrows/shift, revision over uinput, any-key + pointer yield watcher, re-anchor, probe cache, target classes (terminals ⇒ T5) |
| PR-7 | M3 | macOS T1 (`kAXSelectedTextAttribute`) then Windows T2/T3; TSF spike verdict recorded in ADR-0001 follow-up |
| PR-8 | M4 | Tier B refine slot + finals punctuation/ITN; RTF-guarded skip; model picker presets (Latency / Balanced / Accuracy); flicker + WER-vs-oracle harness (fixed corpus, CI-ignored, run on demand) |

## 8. Acceptance tests mapping

| Requirement (from the brief) | Test home |
|---|---|
| Diff invariants, monotonic commits, never-delete-human-chars | `avoxado-draft` property tests (PR-2), fuzz user-typing interleaving |
| WER vs offline oracle ≤1% relative; flicker metric | `avoxado-draft` + a `scripts/wer-check.sh` harness over a fixed local corpus (PR-8; CI-ignored like the punctuation weights test) |
| App matrix (browsers, VS Code, GTK/Qt, LibreOffice, terminal; X11/Wayland/Windows/macOS) | Manual matrix checklist in `docs/capability-probe.md`, updated per PR; probe cache records each result |
| Interrupt tests (user types mid-dictation, switches window, pastes, IME) | Session-level tests with a fake backend + fake typer in `src/session.rs` tests (PR-5/PR-6): typed chars freeze the tail; injected stream replays; yield events |
| Zero regression in batch mode | Existing session tests must stay green unmodified; CI matrix (ubuntu default features, win/mac no-sherpa) is the gate |
| Requirements gating (§6.5): matcher returns `Unmet { reason }` for hard/advisory gates; modal text renders needs-vs-have; presets skip unmet entries | Unit tests on the pure matcher + catalog self-validation of the `requirements` schema (PR-4); GUI wording reviewed in the app matrix checklist |
| No network at runtime | No new runtime HTTP paths; downloads remain the explicit catalog flow |

## 9. Risks

| Risk | Mitigation |
|---|---|
| Open-loop revision lands on changed target text | Yield rules (ADR-0001 §4): any human input freezes the tail; pointer-button + key watchers approximate focus tracking on Wayland |
| uinput keymap gaps (non-ASCII tails) | T4 clipboard tier with save/restore; grapheme-complete keymap is not a goal |
| Terminals (columns, readline) | Target class ⇒ T5, permanently |
| Wayland focus unknown ⇒ typing into the wrong window after a switch the watcher missed | Conservative finalize-and-stop on anchor-loss signals; a compose-window follow spike is out of M0 scope |
| Sherpa endpointing + VAD disagreeing | Both are "silence happened" truths; commit fires once per boundary (first-wins, idempotent at the diff layer) |
| windowed-lane RTF > 0.3 on weak CPUs | Moonshine tiny int8 as the default CPU pick (≈10x smaller decode than whisper), stride-skip backpressure, larger chunks; measured and surfaced |
| Heavy sidecar demand (CT2/faster-whisper, Kyutai) | Not in M1–M4 scope; when evaluated, rides the external-plugin process boundary (UDS + JSON lines), never linked in |

## 10. Status as shipped (v0.5.67)

What of this design is in the tree, as verified by walking the real user
paths (GUI toggle → model load → start → speak → sentence typed → stop)
rather than the components alone. The first pass had passed CI green
while none of those paths worked end to end; the defects that walk
found are listed here so the record says what was actually fixed.

| Piece | State |
|---|---|
| [A] capture ring | Done. Sized at 8 s — the constant had worked out to 128 ms, a 28 ms margin over the loop's 100 ms poll, for batch mode too. |
| [B] Silero VAD segmenter | Done. Closes segments *and* drives the windowed lane's decode gate (the gate was never wired; silence was being decoded). |
| [C] `ZipformerStream` | Done. |
| [C] `WindowedStream` (whisper, Moonshine) | Done, and now reached: models of these kinds move into the pipeline slot when live dictation is on (only streaming Zipformer ever did). A full window is typed as one final instead of losing its first half; silence is never offered to a decoder; the window shrinks when decodes run long so the work per decode stays bounded. |
| [C] `BatchStream` | Not built. Offline-transducer and SenseVoice models keep batch behavior with live dictation on. |
| [D] LocalAgreement-2 | Done. |
| [E] `RevisionPlanner` + property tests | Done. |
| [F] T5 append-only typing | Done — the default, and **verified on real hardware** (Linux, 2026-12-03, v0.5.67: real microphone, real target window, sentences typed as spoken). Consecutive sentences keep a word gap (engines trim their finals; they met as "world.How"). |
| [F] T3 / T2 / T1 in-place correction | Implemented (Linux uinput, Windows SendInput, macOS AX) and **opt-in** ("Correct text in place"): compile-verified on all three, never run on real hardware. |
| [F] human-input yield | Done on all three platforms. The watcher starts with the toggles (not only at app start) and at most once per process. |
| [F] T4 clipboard tier, target classes, re-anchor | Not built (the Linux paste path restores the clipboard). |
| [G] Tier B refiner | Done (`continuous.refine_model`, unset by default). With no refiner the draft final is the final — an early return had been discarding every VAD-closed sentence. |
| [G] finals punctuation / ITN | **Not shipped.** The punctuation model was removed for having no license at source (LICENSES.md §4.6). |
| §5 latency budgets | Per-session decode time and flicker in the session log. No p50/p95 panel; the budgets have not been measured on real hardware. |
| §6.5 hardware gating | Done (probe, chips, modal, hardware-aware filters). No draft-plus-refiner *preset* picker. |
| §8 WER vs offline oracle | **Not measured; the harness is not built.** |
| Session start / model switch / daemon | Fixed: `start()` refused a pipeline-slot model (it checked the legacy slot only), and the daemon loaded the legacy engine regardless of the mode. |

**Verified since the release:** the default path — real microphone →
draft HUD → sentences typed into a real target — ran on Linux with
v0.5.67 on 2026-12-03 and works as designed. Still never exercised on
real hardware: in-place correction (opt-in, every platform), Windows and
macOS end to end, and the wayland/X11 breadth of the app matrix.
Still unmeasured: decoder latency and WER. The toggle stays labelled
experimental and off by default, and is offered on Linux builds only —
the voice-activity model the pipeline segments with ships with the ONNX
lane.

Next, in order: a way
to feed the pipeline from a file so it can be exercised end to end
without speaking; a real-hardware pass of in-place correction; the WER
harness (§8); a freely licensed punctuation
model (LICENSES.md §4.6).
