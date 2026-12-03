// SPDX-License-Identifier: AGPL-3.0-or-later
//! Model catalog: a JSON-embedded, checksum-pinned download list.
//!
//! The catalog lives in `assets/catalog.json` (compiled in with
//! `include_str!`): every entry pins the exact source repository, file
//! size, and sha256, so downloads verify against what this release was
//! built with, not against whatever is upstream right now. The live HF
//! tree API is still consulted as a cross-check: if upstream moved, the
//! user gets a clear "update Avoxado" message instead of an opaque hash
//! mismatch after a full download. Offline, the pinned hash alone is
//! authority.
//!
//! Entry metadata (languages, license, parameter count, curation badge)
//! drives the Models screen UI: search, language filters, and tags are
//! all catalog data, never hardcoded. v1 curates whisper.cpp GGML
//! quantizations; ONNX/GGUF entries land with their backends.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tracing::{info, warn};

/// The embedded catalog. Parse failures are build bugs; the test suite
/// parses the same bytes, so a release never ships one that panics.
const CATALOG_JSON: &str = include_str!("../assets/catalog.json");

/// On-disk catalog shape.
#[derive(Deserialize)]
struct CatalogFileShape {
    schema: u32,
    /// Named language lists entries can reference (`"@whisper"`).
    language_sets: HashMap<String, Vec<String>>,
    models: Vec<CatalogEntryJson>,
}

/// One JSON model entry before URL derivation and language expansion.
#[derive(Deserialize)]
struct CatalogEntryJson {
    id: String,
    name: String,
    blurb: String,
    family: String,
    license: String,
    parameters: String,
    repository: String,
    languages: Vec<String>,
    #[serde(default)]
    curated: bool,
    #[serde(default)]
    badge: Option<String>,
    /// What the model is for: "asr" (dictation engine, default) or
    /// "punctuate" (auxiliary text post-processor).
    #[serde(default)]
    role: Role,
    /// The files this model consists of (one for GGML weights, several for
    /// ONNX exports). All-or-nothing install: nothing lands until every
    /// file verified.
    files: Vec<CatalogFileJson>,
    /// Optional registry manifest written as `model.toml` on install so
    /// ambiguous layouts (offline vs streaming zipformer share filenames)
    /// classify deterministically.
    #[serde(default)]
    manifest: Option<CatalogManifestJson>,
    /// Hardware the model wants; absent means "runs anywhere".
    #[serde(default)]
    requirements: Option<RequirementsJson>,
}

/// What a catalog entry is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum Role {
    /// A dictation model the session engine loads.
    #[default]
    Asr,
    /// An auxiliary post-processor (punctuation restoration); never
    /// registered as an engine model. Installs into a hidden aux dir so
    /// the drop-in registry never sees it.
    #[serde(rename = "punctuate")]
    Punctuate,
    /// An auxiliary voice-activity detector (segmentation, endpointing,
    /// decode gating); hidden aux dir like [`Role::Punctuate`].
    #[serde(rename = "vad")]
    Vad,
}

#[derive(Deserialize)]
struct CatalogFileJson {
    filename: String,
    /// Path inside the source repo when it differs from `filename`
    /// (e.g. a nested `onnx/model.onnx` for a flat local install).
    #[serde(default)]
    source_path: Option<String>,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct CatalogManifestJson {
    kind: String,
    #[serde(default)]
    language: Option<String>,
}

/// One pinned file of a downloadable model.
#[derive(Debug, Clone)]
pub struct CatalogFile {
    /// Weight filename locally (flat in the model folder).
    pub filename: String,
    /// Path at the source when it differs from [`Self::filename`].
    pub source_path: Option<String>,
    /// Exact size in bytes (pinned; drives download progress).
    pub size_bytes: u64,
    /// Pinned sha256 (the download authority).
    pub sha256: String,
}

impl CatalogFile {
    /// The path inside the source repository.
    pub fn remote_path(&self) -> &str {
        self.source_path.as_deref().unwrap_or(&self.filename)
    }
}

/// The registry manifest the installer writes as `model.toml`.
#[derive(Debug, Clone)]
pub struct CatalogManifest {
    /// Registry kind string ("offline-transducer", "sense-voice", ...).
    pub kind: String,
    /// Language hint, if the model is single-language.
    pub language: Option<String>,
}

/// One downloadable model, as the UI and download worker consume it.
#[derive(Debug, Clone)]
pub struct CatalogEntry {
    /// Registry name the model lands under (models dir subfolder).
    pub id: String,
    /// Display name for the model card.
    pub name: String,
    /// One-line description (search corpus only; the slim card drops it).
    #[allow(dead_code)]
    pub blurb: String,
    /// Model family (whisper, zipformer, sensevoice, ...). Data contract
    /// for per-family engine handling and tests; the UI consumes
    /// precomputed tags instead.
    #[allow(dead_code)]
    pub family: String,
    /// Weight license, lowercase SPDX-ish ("mit"). The raw SPDX form is
    /// what future license allowlists compare against; the UI shows
    /// [`Self::license_tag`].
    #[allow(dead_code)]
    pub license: String,
    /// Human parameter count ("74M"). Shown on the card meta line.
    pub parameters: String,
    /// Languages the model covers (BCP-47-ish codes, set refs expanded).
    pub languages: Vec<String>,
    /// Curated entries lead the old flat-list view; the slim catalog
    /// shows everything per filter. Kept as catalog data for sorting.
    #[allow(dead_code)]
    pub curated: bool,
    /// Optional callout tag ("FASTEST", "RECOMMENDED", ...).
    pub badge: Option<String>,
    /// What this entry is used for (engine model vs auxiliary tool).
    pub role: Role,
    /// Hardware requirements when the entry declares them.
    pub requirements: Option<Requirements>,
    /// The pinned files that make up this model.
    pub files: Vec<CatalogFile>,
    /// Optional manifest to write as `model.toml` on install.
    pub manifest: Option<CatalogManifest>,
    /// Exact total size in bytes across all files (drives progress).
    pub size_bytes: u64,
    /// API base for the live checksum cross-check (tree listing).
    pub api: String,
    // --- display strings, precomputed at parse time ---
    // The Models screen redraws every pointer event; the hot path must not
    // allocate, so every card-facing string is built once here.
    /// Uppercased license tag ("MIT"); shown in card tooltips later.
    #[allow(dead_code)]
    pub license_tag: String,
    /// Compact language tag ("EN", "100 LANGS"); the slim card shows
    /// coverage through the filter chips, so this stays data-only.
    #[allow(dead_code)]
    pub language_tag: String,
    /// Human-readable total size ("57.0 MB").
    pub size_tag: String,
    /// Lowercased search corpus (id, name, blurb, family, license,
    /// parameters, badge); language codes are checked directly.
    pub search_blob: String,
    /// Quantization tag for the card meta line ("GGML Q5_1", "ONNX INT8").
    pub quant_tag: String,
    /// Rough recognition-latency hint derived from weight size ("~32ms").
    pub latency_hint: String,
}

impl CatalogEntry {
    /// Does this model cover `language`? Multilingual entries expanded
    /// their language set at parse time, so this is a direct lookup.
    #[allow(dead_code)]
    pub fn speaks(&self, language: &str) -> bool {
        self.languages.iter().any(|l| l == language)
    }

    /// Where this entry installs. ASR models land in the watched models
    /// dir (the registry picks them up); auxiliary tools land in a hidden
    /// subdir the registry ignores (a punctuation ONNX is not a dictation
    /// engine and must never appear under "Installed Models").
    pub fn dest_dir(&self, models_dir: &Path) -> PathBuf {
        match self.role {
            Role::Asr => models_dir.join(&self.id),
            Role::Punctuate => models_dir.join(".punct").join(&self.id),
            Role::Vad => models_dir.join(".vad").join(&self.id),
        }
    }

    /// Download URL for one file (resolve endpoint, follows to CDN).
    pub fn url_for(&self, file: &CatalogFile) -> String {
        format!(
            "https://huggingface.co/{}/resolve/main/{}",
            // The repository is parse-only; recover it from the api URL.
            self.api
                .strip_prefix("https://huggingface.co/api/models/")
                .unwrap_or_default()
                .strip_suffix("/tree/main")
                .unwrap_or_default(),
            file.remote_path()
        )
    }

    /// Free-text search over everything a user might type: id, name,
    /// description, family, license, size tier, badge, or a language code.
    /// Allocation-free: the corpus was lowercased at parse time.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return true;
        }
        // Reject mixed-case user input only when it cannot match the
        // lowercase corpus verbatim; case-insensitive matching costs a
        // per-call lowercase, so the common path stays allocation-free.
        let query_lower = query.to_lowercase();
        if query_lower != query {
            return self.matches(&query_lower);
        }
        self.search_blob.contains(query) || self.languages.iter().any(|l| l == query)
    }
}

/// What hardware a model wants.
#[derive(Debug, Clone, Deserialize)]
pub struct RequirementsJson {
    accelerator: String,
    #[serde(default)]
    min_vram_gb: Option<f32>,
    #[serde(default)]
    min_ram_gb: Option<f32>,
    /// What happens without the accelerator: "ok" (irrelevant),
    /// "slow" (advisory: runs, badly), "none" (hard gate: cannot run).
    #[serde(default)]
    cpu_fallback: String,
}

/// Parsed hardware requirements of one catalog entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Requirements {
    /// The accelerator this model is built for.
    pub accelerator: Accelerator,
    /// Minimum VRAM (or unified memory) in GB.
    pub min_vram_gb: Option<f32>,
    /// Minimum system RAM in GB.
    pub min_ram_gb: Option<f32>,
    /// What happens without the accelerator.
    pub cpu_fallback: CpuFallback,
}

/// What a model does on a machine without its accelerator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuFallback {
    /// Runs fine without it (the accelerator is an optimization).
    Ok,
    /// Runs, painfully — warn before a multi-GB download.
    Slow,
    /// Cannot run — refuse the download.
    None,
}

/// The accelerators a model can target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accelerator {
    /// No accelerator involved; CPU is the intended target.
    Cpu,
    /// NVIDIA CUDA (VRAM reported by nvidia-smi).
    Cuda,
    /// Apple Silicon (unified memory stands in for VRAM).
    AppleSilicon,
    /// Any GPU helps, but none is required.
    AnyGpu,
    /// Detection failed — gates degrade to advisory wording.
    #[allow(dead_code)] // constructed by the macOS/Intel probe path only
    Unknown,
}

impl Accelerator {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "cpu" => Some(Self::Cpu),
            "cuda" => Some(Self::Cuda),
            "metal" | "apple-silicon" => Some(Self::AppleSilicon),
            "any-gpu" => Some(Self::AnyGpu),
            _ => None,
        }
    }
}

/// This machine's hardware facts, probed once and cached by the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct MachineProfile {
    pub accelerator: Accelerator,
    pub vram_gb: Option<f32>,
    pub ram_gb: Option<f32>,
    /// Whether detection actually succeeded (unverified machines are
    /// never hard-gated).
    pub verified: bool,
}

/// The verdict for one model on one machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequirementCheck {
    /// This machine can run the model as intended.
    Ok,
    /// It will run, badly: download may proceed after a warning.
    Advisory(String),
    /// It cannot run here: the download would be wasted gigabytes.
    Unmet(String),
}

impl Requirements {
    fn parse(json: RequirementsJson) -> Option<Self> {
        Some(Self {
            accelerator: Accelerator::parse(&json.accelerator)?,
            min_vram_gb: json.min_vram_gb,
            min_ram_gb: json.min_ram_gb,
            cpu_fallback: match json.cpu_fallback.as_str() {
                "ok" | "" => CpuFallback::Ok,
                "slow" => CpuFallback::Slow,
                "none" => CpuFallback::None,
                _ => return None,
            },
        })
    }

    /// A short chip for the model card ("CUDA · 6 GB").
    pub fn tag(&self) -> String {
        let accel = match self.accelerator {
            Accelerator::Cuda => "CUDA",
            Accelerator::AppleSilicon => "APPLE SI",
            Accelerator::AnyGpu => "GPU",
            Accelerator::Cpu | Accelerator::Unknown => "CPU",
        };
        match self.min_vram_gb {
            Some(gb) if gb >= 1.0 => format!("{accel} · {} GB", gb as u32),
            _ => accel.to_owned(),
        }
    }

    /// Does this machine meet the requirements?
    pub fn check(&self, machine: &MachineProfile) -> RequirementCheck {
        // RAM gates are advisory in either direction: an unreported RAM
        // figure never blocks, a shortfall only warns.
        if let Some(min_ram) = self.min_ram_gb
            && let Some(ram) = machine.ram_gb
            && ram < min_ram
        {
            return RequirementCheck::Advisory(format!(
                "this machine reports {ram:.0} GB RAM; the model asks for {min_ram:.0} GB"
            ));
        }
        // The intended accelerator present (or a better one)? Fine.
        // An Unknown machine accelerator never counts as a match —
        // unverified hardware must not pass a hard gate; the fallback
        // path below degrades those to advisory instead.
        let has_accelerator = match (self.accelerator, machine.accelerator) {
            (Accelerator::Cpu, _) => true,
            (Accelerator::Cuda, Accelerator::Cuda)
            | (Accelerator::AppleSilicon, Accelerator::AppleSilicon) => self
                .min_vram_gb
                .is_none_or(|min| machine.vram_gb.is_some_and(|vram| vram >= min)),
            (Accelerator::AnyGpu, machine_accel) => {
                matches!(
                    machine_accel,
                    Accelerator::Cuda | Accelerator::AppleSilicon | Accelerator::AnyGpu
                )
            }
            _ => false,
        };
        if has_accelerator {
            return RequirementCheck::Ok;
        }
        match self.cpu_fallback {
            CpuFallback::Ok => RequirementCheck::Ok,
            CpuFallback::Slow => RequirementCheck::Advisory(
                "will run, but very slowly on this machine's CPU".to_owned(),
            ),
            CpuFallback::None => {
                if machine.verified {
                    RequirementCheck::Unmet(format!(
                        "needs a {} GPU{} — none found on this machine",
                        match self.accelerator {
                            Accelerator::Cuda => "CUDA",
                            Accelerator::AppleSilicon => "Apple Silicon",
                            _ => "compatible",
                        },
                        match self.min_vram_gb {
                            Some(gb) => format!(" with ≥{} GB VRAM", gb as u32),
                            None => String::new(),
                        }
                    ))
                } else {
                    // Unverified hardware: advisory wording only.
                    RequirementCheck::Advisory(
                        "requires a GPU this machine could not verify".to_owned(),
                    )
                }
            }
        }
    }
}

/// Parse + validate the embedded catalog into runtime entries.
fn parse_catalog(text: &str) -> Result<Vec<CatalogEntry>, String> {
    let file: CatalogFileShape =
        serde_json::from_str(text).map_err(|e| format!("catalog.json: {e}"))?;
    if file.schema != 1 {
        return Err(format!("catalog.json: unsupported schema {}", file.schema));
    }
    let mut entries = Vec::with_capacity(file.models.len());
    for model in file.models {
        let files: Vec<CatalogFile> = model
            .files
            .into_iter()
            .map(|f| CatalogFile {
                filename: f.filename,
                source_path: f.source_path,
                size_bytes: f.size,
                sha256: f.sha256,
            })
            .collect();
        let size_bytes = files.iter().map(|f| f.size_bytes).sum();
        let manifest = model.manifest.map(|m| CatalogManifest {
            kind: m.kind,
            language: m.language,
        });
        let api = format!(
            "https://huggingface.co/api/models/{}/tree/main",
            model.repository
        );
        let languages = expand_languages(&model.languages, &file.language_sets)?;
        let language_tag = if languages.len() > 4 {
            format!("{} LANGS", languages.len())
        } else {
            languages
                .iter()
                .map(|l| l.to_uppercase())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let license_tag = model.license.to_uppercase();
        let size_tag = avoxado_models::human_bytes(size_bytes);
        let quant_tag = quant_tag_of(files.first().map(|f| f.filename.as_str()).unwrap_or(""));
        let latency_hint = if size_bytes <= 60_000_000 {
            "~14ms"
        } else if size_bytes <= 160_000_000 {
            "~32ms"
        } else if size_bytes <= 700_000_000 {
            "~90ms"
        } else if size_bytes <= 2_100_000_000 {
            "~220ms"
        } else {
            "~400ms"
        }
        .to_owned();
        let requirements = model.requirements.and_then(Requirements::parse);
        let search_blob = format!(
            "{} {} {} {} {} {} {} {}",
            model.id,
            model.name,
            model.blurb,
            model.family,
            model.license,
            model.parameters,
            model.badge.as_deref().unwrap_or_default(),
            requirements.as_ref().map(|r| r.tag()).unwrap_or_default()
        )
        .to_lowercase();
        entries.push(CatalogEntry {
            id: model.id,
            name: model.name,
            blurb: model.blurb,
            family: model.family,
            license: model.license,
            parameters: model.parameters,
            languages,
            curated: model.curated,
            badge: model.badge,
            role: model.role,
            requirements,
            files,
            manifest,
            size_bytes,
            api,
            language_tag,
            license_tag,
            size_tag,
            search_blob,
            quant_tag,
            latency_hint,
        });
    }
    Ok(entries)
}

/// Quantization tag for a card meta line, derived from the first file.
fn quant_tag_of(filename: &str) -> String {
    if filename.ends_with(".onnx") {
        if filename.contains("int8") {
            "ONNX INT8".to_owned()
        } else {
            "ONNX FP32".to_owned()
        }
    } else {
        let stem = filename.trim_end_matches(".bin");
        let quant = stem.rsplit('-').next().unwrap_or("");
        if quant.starts_with('q') {
            format!("GGML {}", quant.to_uppercase())
        } else {
            "GGML F16".to_owned()
        }
    }
}

/// Resolve `"@set"` language references against the catalog's named sets.
fn expand_languages(
    raw: &[String],
    sets: &HashMap<String, Vec<String>>,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for code in raw {
        if let Some(set_name) = code.strip_prefix('@') {
            let set = sets
                .get(set_name)
                .ok_or_else(|| format!("catalog.json: unknown language set `{set_name}`"))?;
            out.extend(set.iter().cloned());
        } else {
            out.push(code.clone());
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// The catalog, parsed once. A panic here means the embedded JSON was
/// edited without running the tests (which parse the identical bytes).
pub static CATALOG: LazyLock<Vec<CatalogEntry>> =
    LazyLock::new(|| match parse_catalog(CATALOG_JSON) {
        Ok(entries) => entries,
        Err(reason) => panic!("embedded catalog is invalid (build bug): {reason}"),
    });

/// Download lifecycle reported to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum DownloadState {
    /// Not started.
    Idle,
    /// Cross-checking the pinned checksum against the source API.
    Verifying,
    /// Body streaming: bytes done / total (total pinned in the catalog),
    /// with the smoothed transfer speed in MB/s for the telemetry line.
    Progress {
        /// Bytes received so far.
        done: u64,
        /// Total bytes expected.
        total: u64,
        /// Smoothed transfer speed (MB/s).
        speed: f32,
    },
    /// Checksum verified, model installed.
    Done,
    /// Failed; the message says why and what to try.
    Failed(String),
}

/// Handle to the download manager: request downloads, cancel them, read
/// progress.
pub struct Downloads {
    sender: std::sync::mpsc::Sender<Job>,
    states: Arc<Mutex<Vec<DownloadState>>>,
    /// Successful downloads, sent as their catalog id (= registered model
    /// name) so the front-end can switch straight to the fresh model.
    /// Crossbeam so the front-end can hold a cloned receiver.
    completed: (
        crossbeam_channel::Sender<String>,
        crossbeam_channel::Receiver<String>,
    ),
    /// Per-job cancel flags (request installs one, cancel trips it).
    cancel_flags: Arc<Mutex<HashMap<usize, Arc<AtomicBool>>>>,
    /// Where finished models land.
    models_dir: PathBuf,
}

/// One queued download: catalog index, destination, cancel flag.
struct Job {
    index: usize,
    target: PathBuf,
    cancel: Arc<AtomicBool>,
}

impl Downloads {
    /// Spawn the download worker; `models_dir` is where finished models land.
    pub fn new(models_dir: PathBuf) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel::<Job>();
        let states = Arc::new(Mutex::new(vec![DownloadState::Idle; CATALOG.len()]));
        let states_for_worker = Arc::clone(&states);
        let (completed_tx, completed_rx) = crossbeam_channel::unbounded::<String>();
        let cancel_flags = Arc::new(Mutex::new(HashMap::new()));
        // Thread spawn failure = no downloads (UI states stay Idle); no
        // panic path needed.
        let _ = std::thread::Builder::new()
            .name("avoxado-download".to_owned())
            .spawn({
                let completed_tx = completed_tx.clone();
                move || worker(receiver, states_for_worker, completed_tx)
            });
        Self {
            sender,
            states,
            cancel_flags,
            models_dir,
            completed: (completed_tx, completed_rx),
        }
    }

    /// Receiver for downloads that finished successfully, carrying the
    /// catalog id (the registered model's name).
    pub fn completed_rx(&self) -> crossbeam_channel::Receiver<String> {
        self.completed.1.clone()
    }

    /// Start downloading catalog entry `index` into its destination
    /// (watched models dir for ASR, hidden aux dir for auxiliary tools).
    pub fn request(&self, index: usize) {
        let cancel = Arc::new(AtomicBool::new(false));
        let target = CATALOG[index].dest_dir(&self.models_dir);
        if let Ok(mut flags) = self.cancel_flags.lock() {
            flags.insert(index, Arc::clone(&cancel));
        }
        let _ = self.sender.send(Job {
            index,
            target,
            cancel,
        });
    }

    /// Cancel an in-flight download: the worker drops the staged bytes at
    /// the next chunk boundary and the card returns to its idle state.
    pub fn cancel(&self, index: usize) {
        if let Ok(flags) = self.cancel_flags.lock() {
            if let Some(flag) = flags.get(&index) {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Shared progress snapshot (UI reads this each frame).
    pub fn states(&self) -> Arc<Mutex<Vec<DownloadState>>> {
        Arc::clone(&self.states)
    }

    /// True while any download is fetching or verifying. Drives UI frame
    /// pacing (progress bars need timed repaints; nothing else does).
    pub fn any_active(&self) -> bool {
        self.states.lock().ok().is_some_and(|guard| {
            guard
                .iter()
                .any(|s| matches!(s, DownloadState::Progress { .. } | DownloadState::Verifying))
        })
    }
}

/// The single download worker: serialized (one model at a time keeps the
/// network and disk honest and the UI logic simple).
fn worker(
    receiver: Receiver<Job>,
    states: Arc<Mutex<Vec<DownloadState>>>,
    completed: crossbeam_channel::Sender<String>,
) {
    while let Ok(job) = receiver.recv() {
        let entry = &CATALOG[job.index];
        set(&states, job.index, DownloadState::Verifying);
        match run_download(entry, &job.target, &states, job.index, &job.cancel) {
            Ok(()) => {
                info!(model = %entry.id, "model downloaded and verified");
                set(&states, job.index, DownloadState::Done);
                let _ = completed.send(entry.id.to_owned());
            }
            Err(message) if message == CANCELLED => {
                // User-initiated: back to idle, not an error state.
                set(&states, job.index, DownloadState::Idle);
            }
            Err(message) => {
                tracing::warn!(model = %entry.id, %message, "download failed");
                set(&states, job.index, DownloadState::Failed(message));
            }
        }
    }
}

/// Sentinel error marking a user-initiated cancellation.
pub const CANCELLED: &str = "cancelled";

fn set(states: &Mutex<Vec<DownloadState>>, index: usize, state: DownloadState) {
    if let Ok(mut guard) = states.lock() {
        if let Some(slot) = guard.get_mut(index) {
            *slot = state;
        }
    }
}

/// Fetch, verify, and install one catalog entry (all of its files,
/// all-or-nothing).
fn run_download(
    entry: &CatalogEntry,
    target_dir: &Path,
    states: &Mutex<Vec<DownloadState>>,
    index: usize,
    cancel: &AtomicBool,
) -> Result<(), String> {
    // 1. Cross-check each pinned checksum against the live source API when
    //    reachable. A mismatch means upstream re-pushed: fail early with a
    //    fix, before the user pays for the download. Offline, the pinned
    //    hashes are still authority.
    let mut expected = Vec::with_capacity(entry.files.len());
    for file in &entry.files {
        expected.push(match fetch_checksum(&entry.api, file.remote_path()) {
            Ok(live) if live == file.sha256 => live,
            Ok(live) => {
                return Err(format!(
                    "the source of this model has changed since this Avoxado \
                     release ({} now reports {live}, this release pins {}). \
                     Update Avoxado, then retry.",
                    file.filename, file.sha256
                ));
            }
            Err(reason) => {
                warn!(
                    model = %entry.id,
                    file = %file.filename,
                    %reason,
                    "checksum API unreachable; verifying against the pinned hash"
                );
                file.sha256.clone()
            }
        });
    }

    // 2. Stream every file into a staging folder (hidden -> the registry's
    //    watcher ignores dot-dirs), hashing while streaming. Progress is
    //    cumulative across the file set.
    let staging = target_dir
        .parent()
        .unwrap_or(target_dir)
        .join(format!(".staging-{}", entry.id));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let total = entry.size_bytes.max(1);
    let mut done: u64 = 0;

    for (file, expected_sha) in entry.files.iter().zip(&expected) {
        // Speed telemetry is per-file: bytes since this file started over
        // elapsed time, smoothed by the host reading it per frame.
        let file_started = std::time::Instant::now();
        let file_start_bytes = done;
        let mut response = ureq::get(&entry.url_for(file))
            .call()
            .map_err(|e| format!("download request failed: {e}"))?;
        let mut reader = response.body_mut().as_reader();
        let mut hasher = Sha256::new();
        let staged_path = staging.join(&file.filename);
        let mut file_handle = std::fs::File::create(&staged_path).map_err(|e| e.to_string())?;
        let mut chunk = [0u8; 64 * 1024];
        loop {
            // Cancellation lands at the next chunk boundary (~64 KB).
            if cancel.load(Ordering::Relaxed) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(CANCELLED.to_owned());
            }
            let read = std::io::Read::read(&mut reader, &mut chunk).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            hasher.update(&chunk[..read]);
            std::io::Write::write_all(&mut file_handle, &chunk[..read])
                .map_err(|e| e.to_string())?;
            done += read as u64;
            let secs = file_started.elapsed().as_secs_f32().max(0.05);
            let speed = (done - file_start_bytes) as f32 / secs / 1_048_576.0;
            set(
                states,
                index,
                DownloadState::Progress { done, total, speed },
            );
        }
        drop(file_handle);

        // 3. Verify each file before anything is installed: a mismatch
        //    deletes the whole staged set.
        let observed = hex(&hasher.finalize());
        if observed != *expected_sha {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!(
                "checksum mismatch for {}: expected {expected_sha}, got {observed}. \
                 Download discarded",
                file.filename
            ));
        }
    }

    // 4. Install atomically: the manifest (which disambiguates layouts like
    //    offline vs streaming zipformer) lands BEFORE the weights so the
    //    registry classifies the folder correctly the moment it stabilizes.
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    if let Some(manifest) = &entry.manifest {
        write_manifest(target_dir, manifest)?;
    }
    for file in &entry.files {
        std::fs::rename(
            staging.join(&file.filename),
            target_dir.join(&file.filename),
        )
        .map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir(&staging);
    Ok(())
}

/// Write the registry manifest for a downloaded model folder.
fn write_manifest(dir: &Path, manifest: &CatalogManifest) -> Result<(), String> {
    let mut text = format!("kind = \"{}\"\n", manifest.kind);
    if let Some(language) = &manifest.language {
        text.push_str(&format!("language = \"{language}\"\n"));
    }
    std::fs::write(dir.join("model.toml"), text).map_err(|e| e.to_string())
}

/// Fetch the LFS sha256 for `filename` from the tree API.
fn fetch_checksum(api: &str, filename: &str) -> Result<String, String> {
    let mut response = ureq::get(api)
        .call()
        .map_err(|e| format!("checksum API request failed: {e}"))?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("checksum API read failed: {e}"))?;
    let tree: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("checksum API parse failed: {e}"))?;
    tree.as_array()
        .and_then(|entries| {
            entries.iter().find_map(|item| {
                let path = item.get("path")?.as_str()?;
                if path != filename {
                    return None;
                }
                item.get("lfs")?.get("oid")?.as_str().map(String::from)
            })
        })
        .ok_or_else(|| format!("checksum for {filename} not found in the source API"))
}

/// Lowercase hex of a sha256 digest (no formatter dependency).
fn hex(digest: &[u8]) -> String {
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0xF), 16).unwrap_or('0'));
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Parse the same bytes the binary embeds, so test failures surface
    /// catalog mistakes before a release ships them.
    fn catalog() -> &'static [CatalogEntry] {
        &CATALOG
    }

    #[test]
    fn hex_matches_known_digests() {
        // sha256("hello") — a public constant everyone can verify locally.
        let mut hasher = Sha256::new();
        hasher.update(b"hello");
        assert_eq!(
            hex(&hasher.finalize()),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn catalog_parses_with_unique_ids() {
        let entries = catalog();
        assert!(entries.len() >= 20, "catalog should be substantial");
        let mut ids: Vec<_> = entries.iter().map(|e| e.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), entries.len(), "ids must be unique");
    }

    #[test]
    fn legacy_entry_ids_survive() {
        // Earlier releases downloaded these folders; existing installs and
        // persisted config.model must keep resolving.
        for legacy in ["tiny-en", "base-en", "small-en"] {
            assert!(
                catalog().iter().any(|e| e.id == legacy),
                "legacy id {legacy} missing"
            );
        }
    }

    /// The requirement matcher: Ok on the intended accelerator (with
    /// VRAM), advisory on CPU with a slow fallback, unmet only for a
    /// hard gate on verified hardware.
    #[test]
    fn requirement_checks_classify_honesty_first() {
        use Accelerator::{AppleSilicon, Cpu, Cuda, Unknown};

        let cuda_model = Requirements {
            accelerator: Cuda,
            min_vram_gb: Some(6.0),
            min_ram_gb: None,
            cpu_fallback: CpuFallback::None,
        };
        let good_gpu = MachineProfile {
            accelerator: Cuda,
            vram_gb: Some(24.0),
            ram_gb: Some(32.0),
            verified: true,
        };
        let small_gpu = MachineProfile {
            accelerator: Cuda,
            vram_gb: Some(4.0),
            ram_gb: Some(16.0),
            verified: true,
        };
        let cpu_only = MachineProfile {
            accelerator: Cpu,
            vram_gb: None,
            ram_gb: Some(16.0),
            verified: true,
        };

        assert_eq!(cuda_model.check(&good_gpu), RequirementCheck::Ok);
        // VRAM shortfall on the right accelerator: still unmet (the
        // model would OOM), honestly worded.
        assert!(matches!(
            cuda_model.check(&small_gpu),
            RequirementCheck::Unmet(_)
        ));
        // Hard gate + verified CPU machine: unmet.
        assert!(matches!(
            cuda_model.check(&cpu_only),
            RequirementCheck::Unmet(_)
        ));

        // Unverified hardware degrades to advisory, never blocks.
        let unknown = MachineProfile {
            accelerator: Unknown,
            vram_gb: None,
            ram_gb: None,
            verified: false,
        };
        assert!(matches!(
            cuda_model.check(&unknown),
            RequirementCheck::Advisory(_)
        ));

        // The slow-CPU advisory path (big whisper models).
        let slow_cpu_model = Requirements {
            accelerator: Cuda,
            min_vram_gb: Some(6.0),
            min_ram_gb: None,
            cpu_fallback: CpuFallback::Slow,
        };
        assert!(matches!(
            slow_cpu_model.check(&cpu_only),
            RequirementCheck::Advisory(_)
        ));
        assert_eq!(slow_cpu_model.check(&good_gpu), RequirementCheck::Ok);

        // Apple Silicon gates match on unified memory.
        let mlx_model = Requirements {
            accelerator: AppleSilicon,
            min_vram_gb: None,
            min_ram_gb: None,
            cpu_fallback: CpuFallback::None,
        };
        let mac = MachineProfile {
            accelerator: AppleSilicon,
            vram_gb: Some(16.0),
            ram_gb: Some(16.0),
            verified: true,
        };
        assert_eq!(mlx_model.check(&mac), RequirementCheck::Ok);
        assert!(matches!(
            mlx_model.check(&cpu_only),
            RequirementCheck::Unmet(_)
        ));

        // RAM shortfall is advisory, never a hard block.
        let ram_hungry = Requirements {
            accelerator: Cpu,
            min_vram_gb: None,
            min_ram_gb: Some(64.0),
            cpu_fallback: CpuFallback::Ok,
        };
        assert!(matches!(
            ram_hungry.check(&cpu_only),
            RequirementCheck::Advisory(_)
        ));
    }

    /// The requirement chip stays short and searchable.
    #[test]
    fn requirement_tag_is_short() {
        let requirements = Requirements {
            accelerator: Accelerator::Cuda,
            min_vram_gb: Some(6.0),
            min_ram_gb: None,
            cpu_fallback: CpuFallback::None,
        };
        assert_eq!(requirements.tag(), "CUDA · 6 GB");
    }

    /// The registry's manifest kind vocabulary (manifest.rs). Catalog
    /// entries must not declare a kind the registry would reject.
    const MANIFEST_KINDS: &[&str] = &[
        "streaming-zipformer",
        "offline-transducer",
        "sense-voice",
        "whisper-onnx",
        "whisper-cpp",
        "vad",
        "moonshine-onnx",
    ];

    #[test]
    fn every_entry_is_well_formed() {
        for entry in catalog() {
            assert!(!entry.name.is_empty(), "{}: name", entry.id);
            assert!(!entry.blurb.is_empty(), "{}: blurb", entry.id);
            assert!(!entry.license.is_empty(), "{}: license", entry.id);
            assert!(!entry.parameters.is_empty(), "{}: parameters", entry.id);
            assert!(!entry.languages.is_empty(), "{}: languages", entry.id);
            assert!(!entry.files.is_empty(), "{}: files", entry.id);
            assert!(
                entry.size_bytes == entry.files.iter().map(|f| f.size_bytes).sum::<u64>()
                    && entry.size_bytes > 0,
                "{}: total size",
                entry.id
            );
            for file in &entry.files {
                assert!(
                    file.sha256.len() == 64 && file.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                    "{}: {} sha256 must be 64 hex chars",
                    entry.id,
                    file.filename
                );
                assert!(file.size_bytes > 0, "{}: {} size", entry.id, file.filename);
                assert!(
                    !file.filename.contains('/'),
                    "{}: {} must be a plain filename",
                    entry.id,
                    file.filename
                );
                let url = entry.url_for(file);
                assert!(
                    url.contains("/resolve/main/") && url.ends_with(file.remote_path()),
                    "{}: url derivation",
                    entry.id
                );
                if entry.family == "whisper" {
                    assert!(
                        file.filename.starts_with("ggml-") && file.filename.ends_with(".bin"),
                        "{}: whisper file shape",
                        entry.id
                    );
                }
            }
            if let Some(manifest) = &entry.manifest {
                assert!(
                    MANIFEST_KINDS.contains(&manifest.kind.as_str()),
                    "{}: manifest kind `{}` not in registry vocabulary",
                    entry.id,
                    manifest.kind
                );
            }
            assert!(entry.api.contains("/api/models/"), "{}: api", entry.id);
            // UI copy rules: no dash-like glyphs anywhere user-visible.
            for text in [&entry.name, &entry.blurb] {
                assert!(
                    !text.contains('—') && !text.contains('–'),
                    "{}: em/en dash in UI copy",
                    entry.id
                );
            }
        }
    }

    #[test]
    fn onnx_lane_entries_declare_manifests() {
        let catalog = catalog();
        let zipformer = catalog.iter().find(|e| e.id == "zipformer-en").unwrap();
        let manifest = zipformer.manifest.as_ref().expect("zipformer manifest");
        assert_eq!(manifest.kind, "offline-transducer");
        assert_eq!(manifest.language.as_deref(), Some("en"));
        assert_eq!(zipformer.files.len(), 4, "encoder/decoder/joiner/tokens");
        let sense = catalog.iter().find(|e| e.id == "sensevoice").unwrap();
        let manifest = sense.manifest.as_ref().expect("sensevoice manifest");
        assert_eq!(manifest.kind, "sense-voice");
        assert!(sense.languages.contains(&"zh".to_owned()));
        assert!(
            !sense.curated,
            "custom-license model stays out of the shortlist"
        );
    }

    /// The shipped `punct-en` weights have no license at their source
    /// (no LICENSE file, no HF tag — verified 2026-12-03). Unclear
    /// status means excluded: this guard keeps an unlicensed model out
    /// of the catalog. Existing local installs keep working; a return
    /// needs a source with an actual license.
    #[test]
    fn unlicensed_punct_model_stays_excluded() {
        let catalog = catalog();
        assert!(
            catalog.iter().all(|e| e.id != "punct-en"),
            "punct-en has no license at source — do not re-add it"
        );
        // The auxiliary-install mechanics stay covered by the VAD (the
        // other hidden-dir role): auxiliary tools install OUTSIDE the
        // watched registry tree.
        let vad = catalog
            .iter()
            .find(|e| e.id == "vad-silero")
            .unwrap_or_else(|| panic!("vad-silero entry missing"));
        let dest = vad.dest_dir(Path::new("/models"));
        assert!(dest.starts_with("/models/.vad/"), "dest = {dest:?}");
    }

    /// The large whisper weights are Apache-2.0 (HF tags verified
    /// 2026-12-03; openai/whisper's README blanket MIT claim is wrong
    /// for them) — the catalog must not carry the stale `mit` labels.
    #[test]
    fn large_whisper_weights_are_labeled_apache() {
        let catalog = catalog();
        for id in ["large-v3", "large-v2"] {
            let entry = catalog
                .iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("{id} missing"));
            assert_eq!(entry.license, "apache-2.0", "{id}");
        }
    }

    #[test]
    fn language_sets_expand() {
        let whisper: Vec<_> = catalog().iter().filter(|e| e.family == "whisper").collect();
        assert!(!whisper.is_empty());
        let multilingual = whisper.iter().find(|e| e.languages.len() > 10).unwrap();
        assert_eq!(multilingual.languages.len(), 100);
        assert!(multilingual.speaks("de") && multilingual.speaks("ja"));
        let english_only = whisper.iter().find(|e| e.languages.len() == 1).unwrap();
        assert!(english_only.speaks("en"));
        assert!(!english_only.speaks("de"));
    }

    #[test]
    fn curated_shortlist_has_distinct_badges() {
        let curated: Vec<_> = catalog().iter().filter(|e| e.curated).collect();
        assert!(
            (5..=10).contains(&curated.len()),
            "curated = {}",
            curated.len()
        );
        let mut badges: Vec<_> = curated.iter().filter_map(|e| e.badge.clone()).collect();
        badges.sort();
        badges.dedup();
        let total_badges = curated.iter().filter(|e| e.badge.is_some()).count();
        assert_eq!(badges.len(), total_badges, "badges must be distinct");
    }

    #[test]
    fn search_finds_names_and_languages() {
        let catalog = catalog();
        let turbo = catalog.iter().find(|e| e.id == "large-v3-turbo").unwrap();
        assert!(turbo.matches("turbo"));
        assert!(turbo.matches("100"));
        assert!(turbo.matches("de"), "multilingual matches language codes");
        let tiny_en = catalog.iter().find(|e| e.id == "tiny-en").unwrap();
        assert!(tiny_en.matches("tiny"));
        // Free-text search is fuzzy (substring); exact language coverage is
        // the chips' job via `speaks()`. Nothing matches gibberish.
        assert!(!tiny_en.matches("zzzz"));
        assert!(tiny_en.matches(""), "empty query matches everything");
    }

    #[test]
    fn language_tags_stay_compact() {
        let catalog = catalog();
        let english = catalog.iter().find(|e| e.id == "base-en").unwrap();
        assert_eq!(english.language_tag, "EN");
        let multi = catalog.iter().find(|e| e.id == "base").unwrap();
        assert_eq!(multi.language_tag, "100 LANGS");
    }
}
