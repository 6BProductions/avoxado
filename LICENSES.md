# LICENSES — model & dependency license matrix

Continuous-dictation M0 deliverable. Every row below was verified against
the live LICENSE file, HF model-card metadata (HF API `license` field), or
ModelScope API on **2026-12-03** — not from memory. Pinned references are
what the verification actually saw; adoption of any artifact re-pins it in
`assets/catalog.json` (sha256 per file) and re-checks the license tag at
that pin.

**Project license: AGPL-3.0-or-later** (`LICENSE-AGPL`, workspace-wide).
Consequences, checked:

- **Apache-2.0 is compatible with GPLv3/AGPLv3** (one-way: Apache-2.0
  material may be included in a GPLv3 work under §7). No process
  isolation is *required* by license; where we still isolate heavy or
  Python-native stacks (CTranslate2/faster-whisper, Kyutai/moshi), the
  reason is robustness and packaging, not law — they ride the
  external-plug-in process boundary (`PLUGINS.md`), never link in.
- **Weight files are data, not linked code.** Distributing them (via the
  checksum-verified catalog download) requires carrying attribution and
  the weights' own license; it does not make the weights part of the
  AGPL work — the same boundary the README already states for models.
- **Code dependencies** stay gated by `deny.toml`'s permissive-only
  allowlist; new SPDX ids need a read license text in `assets/licenses/`
  before `scripts/write-third-party-notices.py` will pass.

Legend: **Shipped** = already in `assets/catalog.json` or the binary;
**Planned** = a milestone in `docs/design/continuous-dictation.md`;
**Optional** = evaluate/sidecar lane; **Excluded** = do not adopt.

## 1. Runtimes & toolkits (code)

| Artifact | SPDX | Pin (verified 2026-12-03) | Use | Notes |
|---|---|---|---|---|
| whisper.cpp | MIT | `v1.9.6` | Shipped (static, via whisper-rs) | `models/` README carries no license text of its own — GGML conversions inherit the upstream weights' license per model |
| whisper-rs | Unlicense | `0.16.0` (crates.io; repo on Codeberg) | Shipped | Compiles vendored whisper.cpp (MIT) from a submodule; MIT notice already carried by the notices pipeline |
| sherpa-onnx | Apache-2.0 | crate `2.0.2` in-tree; upstream `v2.0.3` | Shipped (prebuilt shared lib via `scripts/fetch-sherpa-onnx.sh`) | The build downloads prebuilt **onnxruntime 1.28.2** from `csukuangfj/onnxruntime-libs`, which ships no license file. Upstream onnxruntime is MIT (verified via PyPI package metadata). **Done 2026-12-03:** the upstream MIT notice now lives at `assets/licenses/onnxruntime.txt`, referenced here — we redistribute those shared libraries |
| onnxruntime | MIT (PyPI metadata) | `1.32.0` on PyPI | Bundled inside sherpa libs | See row above; GitHub routes 404'd during verification — record PyPI as source |
| faster-whisper | MIT | `v1.2.1` | Optional sidecar | Pulls ctranslate2 + onnxruntime + tokenizers at runtime — Python process, stays outside the binary |
| CTranslate2 | MIT | `v4.9.1` | Optional sidecar | — |
| NeMo | Apache-2.0 | `v3.0.0` | Optional (training/export tooling only) | Never shipped |
| FunASR (toolkit) | MIT | master 2026-12-03 | Attribution chain for SenseVoice / CT-Transformer | Toolkit code MIT; weights licensed per model card (see §2) |
| parakeet-mlx | Apache-2.0 | repo `senstella/parakeet-mlx` @ `4a0c839` | Optional, Apple Silicon | Consumes `mlx-community/parakeet-tdt-0.6b-v3` (CC-BY-4.0) |
| Vosk | Apache-2.0 | `alphacep/vosk-api` @ `3be6700` | Optional low-CPU lane | GitHub org is `alphacep` (not alphacephei) |
| Kaldi | Apache-2.0 | `kaldi-asr/kaldi` @ `e02e35f` | Attribution only (Vosk lineage) | — |
| Kyutai STT code | MIT (Python) / Apache-2.0 (Rust backend) | `kyutai-labs/delayed-streams-modeling` @ `4c4f65e` | Evaluate (genuinely streaming) | "MIT for the Python parts, Apache license for the Rust backend" — not plain MIT; GPU-oriented runtime (moshi/moshi-server) |

## 2. Models & weights

| Model | Weights license (HF tag / card) | Pin (verified 2026-12-03) | Use | Notes & gotchas |
|---|---|---|---|---|
| Whisper `large-v3-turbo` | **MIT** | sha `41f01f3f` | Shipped (GGML) | `gated: false` |
| Whisper `large-v3` | **Apache-2.0** | sha `06f233fe` | Shipped (GGML) | ⚠ openai/whisper README claims MIT blanketly; the HF tag is Apache-2.0 — the tag wins. Catalog relabeled 2026-12-03 (regression test `large_whisper_weights_are_labeled_apache`) |
| Whisper `large-v2` | **Apache-2.0** | sha `ae464276` | Shipped (GGML) | Verified via HF API 2026-12-03; catalog relabeled with large-v3 |
| distil-whisper `distil-large-v3` | MIT | sha `8d451f7d` | Planned (batch lane) | Code repo moved to `huggingface/distil-whisper` (old `distil-whisper` org 404s); `gated: false` |
| distil-whisper `distil-small.en` | MIT | sha `9e4a67ca` | Planned | — |
| Streaming Zipformer EN (`sherpa-onnx-streaming-zipformer-en-2023-06-26`) | Apache-2.0 | sha `672fbf1` | **Shipped** (`zipformer-live-en`) — Tier A engine | Trained in icefall (Apache-2.0). The older `k2fsa-Zipformer-streaming-ASR-2023-05-25` repo is gone — never cite it |
| Streaming Zipformer multi zh-hans (`...multi-zh-hans-2023-12-12`) | Apache-2.0 | sha `ac54a23` | Planned (CJK Tier A) | There is **no** multilingual 2023-06-26 model — docs confirm EN-only |
| Kroko streaming fr/de/es (`...zipformer-{fr,de,es}-kroko-2025-08-06`) | **CC-BY-SA (verified via chain)** — export README has no license file; it points at `Banafo/Kroko-ASR`, which states "Apache-2.0 engine. Models licensed separately (CC-BY-SA community or commercial OEM)" (verified 2026-12-03) | export repo exists, files unpinned at source | Shipped (`zipformer-live-{fr,de,es}`) | CC-BY-SA on weights = data copyleft (binds weight derivatives, not Avoxado's code); attribution carried on the model card blurb ✓. Commercial OEM licensing exists upstream if the project ever needs it |
| Silero VAD (`silero_vad.onnx`) | **MIT** (whole repo incl. ONNX) | master @ `446da2a`, tag `v6.3` | Planned (M2 `Segmenter`) | Premise inverted vs. common belief: `silero-vad` has been MIT since repo creation (2020); the **older** `silero-models` repo is CC-BY-NC-SA — never mix assets from there. Maintainer confirmed ONNX = MIT (issue #816, 2026-10-25) |
| Paraformer-large (zh) | Apache-2.0 (ModelScope field) | unpinned (ModelScope API) | Planned (zh finals) | HF export `csukuangfj/sherpa-onnx-paraformer-zh-2023-03-28` is tagged `mit` — inconsistent with upstream; treat upstream as authoritative |
| SenseVoice-Small | Code MIT; **weights: FunASR Model License v1.1** (custom, non-OSI) | HF sha `3847d57` | **Shipped** (`sensevoice`) | No non-commercial clause (commercial use allowed per official clarification), but: attribution + model-name retention (§2.2), Alibaba copyright, termination clauses. **Accepted with flags:** keep attribution + name on the model card; do not strip model identity |
| CT-Transformer punctuation (zh-cn) | Apache-2.0 (ModelScope) | unpinned (ModelScope API) | Attribution chain for shipped `punct-en` | en-en ModelScope model delisted (404); `csukuangfj/sherpa-onnx-punct-ct-transformer-en` removed (401); live zh-en mirror has **no license metadata** — cite upstream zh-cn Apache-2.0 + FunASR MIT |
| `punct-en` (`lorneluo/sherpa-onnx-online-punct-en-2024-08-06`) | **NONE FOUND** — repo has no LICENSE file and no HF tag (verified 2026-12-03: tree lists only `.gitattributes`, `bpe.vocab`, `model.int8.onnx`) | git sha `aad05f2d` | **EXCLUDED** (was Shipped) | Unclear status means excluded, per the standing rule. Removed from the catalog with a regression test (`unlicensed_punct_model_stays_excluded`). Existing local installs keep working; restoration needs a source with an actual license (candidates: the zh-en CT-Transformer mirror also lacks tags; the ModelScope zh-cn upstream is Apache-2.0 — an owner decision on the attribution chain) |
| Parakeet TDT 0.6b v2 | CC-BY-4.0 | sha `c00e3877` | Planned (Tier B refine) | Card: commercial use explicitly allowed; only boilerplate ethics language |
| Parakeet TDT 0.6b v3 | CC-BY-4.0 | sha `541d1f99` | Planned | `parakeet-tdt-0.6b-en` **does not exist** — v2/v3 are the English models |
| sherpa-onnx Parakeet exports (`sherpa-onnx-nemo-parakeet-tdt-0.6b-v2` + int8/fp16) | cc-by-4.0 (mirrors NVIDIA tag) | sha `4d60403` | Planned (ONNX route for refine) | Export repos mirror the NVIDIA weight tag |
| Streaming FastConformer hybrid (`stt_en_fastconformer_hybrid_large_streaming_multi`) | CC-BY-4.0 | sha `ae981433` | Planned (cache-aware Tier A alternative) | ⚠ Suffixes `80ms`/`multi` are **latency look-aheads**, not sample rates; no `40ms`/`ls` variants exist under the nvidia org |
| Voxtral-Mini-3B-2507 | Apache-2.0 | sha `3060fe34` | Optional GPU lane (needs ≥9.5 GB VRAM, vLLM-first) | No CPU path documented; **correction to the brief: `Voxtral-Large-24B` does not exist — `Voxtral-Small-24B-2507` is the 24B ASR model and is Apache-2.0 too**. Gated restricted members are TTS/arabic-realtime variants we don't use |
| Kyutai `stt-1b-en_fr` | CC-BY-4.0 | sha `1c34c6b4` | Evaluate | Weights README: CC-BY 4.0 |
| Kyutai `stt-2.6b-en` | CC-BY-4.0 | sha `a07aec56` | Evaluate (GPU) | — |
| Vosk models (e.g. `vosk-model-small-en-us-0.15`) | **Per-model** (models page has a license column) | per model | Optional low-CPU lane | Catalog is a mixed bag: AGPL (daanzu), LGPL (zamia), **CC-BY-NC-SA** (pguyot fr, tl-ph, nl), GPLv3 (pt-fb) rows exist — check each row individually; `small-en-us-0.15` = Apache-2.0 |
| Moonshine (tiny/base, streaming) | **MIT now** (English + all streaming models) | HF `moonshine-tiny` sha `390624ed`; repo `moonshine-ai/moonshine` @ `d8d8fa2` | **Adopted — English models only** (owner decision 2026-12-03) | The brief's REJECT premise was outdated; exact fetched text — "Moonshine models are released under the MIT License by default, in every language and at every size." Only legacy **non-streaming non-English** models remain under the non-commercial Moonshine Community License. **Scope guards:** (1) catalog entries are English tiny/base (+ any streaming variant once the runtime supports it); (2) the untagged sherpa-onnx exports of ar/es/ja/zh/ko/uk/vi (`csukuangfj2/sherpa-onnx-moonshine-*-quantized-2026-02-27`) map exactly onto the legacy NC list — **never ship them**; (3) cite upstream usefulsensors MIT + the export repo on the model card. sherpa-onnx 2.0.2 already exposes `OfflineMoonshineModelConfig` (v1: 4 files, v2: 2 files) — windowed lane, no new dependency |

## 3. Standing exclusions (from the brief)

- Anything **CC-BY-NC** / non-commercial / field-of-use restricted
  (e.g. legacy Moonshine non-English models, `silero-models` assets,
  NC rows of the Vosk catalog).
- Proprietary SDKs and cloud APIs — Speech never leaves the machine;
  no network at runtime.
- GPL-2.0-only code: the notices script already refuses it; Apache-2.0
  and CC-BY-* material keeps flowing only through the data boundary.

## 4. Compliance mechanics & open actions

Enforced today: `cargo deny check` in CI (permissive-only SPDX allowlist
for code deps), generated `THIRD-PARTY-NOTICES.md` (script refuses a
missing license text in `assets/licenses/`), sha256-pinned catalog
downloads cross-checked against the HF API.

Open actions from this matrix:

1. ~~Catalog license-field fixes~~ **Done 2026-12-03**: `large-v3` and
   `large-v2` relabeled `apache-2.0` (both verified via the HF API);
   `large-v3-turbo` confirmed `mit`.
2. ~~onnxruntime MIT notice~~ **Done 2026-12-03**:
   `assets/licenses/onnxruntime.txt`.
3. ~~Verify at adoption~~ **Done 2026-12-03**: Kroko fr/de/es confirmed
   CC-BY-SA via the Banafo upstream chain; `punct-en` has **no license
   at source** and was removed from the catalog (regression-tested).
4. ~~Moonshine~~ **Resolved 2026-12-03**: adopted, English models only;
   see the §2 row for the scope guards that keep the legacy
   non-commercial non-English exports out of the catalog.
5. Every future catalog entry re-verifies its `license` field against
   the pinned source at addition time — the catalog self-validation test
   is extended to refuse an entry whose license id is absent from the
   matrix above.
6. **Punctuation replacement (decision needed):** the punctuation
   feature's download path is suspended until a licensed English model
   is pinned — candidates are the zh-en CT-Transformer mirror (no tags;
   upstream ModelScope zh-cn is Apache-2.0) or an owner-approved
   attribution-chain decision. Existing local installs are unaffected.
