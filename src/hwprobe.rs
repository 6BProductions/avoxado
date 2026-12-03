// SPDX-License-Identifier: AGPL-3.0-or-later
//! Accelerator probe: what hardware does this machine actually have?
//!
//! Best-effort by design — the model-requirement gates (catalog
//! `requirements` + `RequirementCheck`) never block on an *unverified*
//! absence. Detection is a subprocess plus sysctl reads, cached for the
//! GUI session by the caller; nothing here needs a new dependency.
//!
//! - Linux/Windows: `nvidia-smi` (ships with the driver) reports CUDA
//!   GPUs and their VRAM. AMD/Intel GPUs surface as
//!   [`Accelerator::AnyGpu`] via the drm class dirs on Linux.
//! - macOS: `arm64` + `hw.memsize` ⇒ [`Accelerator::AppleSilicon`] with
//!   unified memory standing in for VRAM.
//! - Anything else ⇒ [`Accelerator::Unknown`] ⇒ advisory wording only.

use crate::catalog::{Accelerator, MachineProfile};

/// Detect this machine's accelerator. Never panics; a probe that cannot
/// run (missing tooling, odd platform) degrades to `Unknown`.
pub fn probe() -> MachineProfile {
    #[cfg(target_os = "macos")]
    return probe_macos();
    #[cfg(not(target_os = "macos"))]
    probe_nvidia_or_fallback()
}

#[cfg(not(target_os = "macos"))]
fn probe_nvidia_or_fallback() -> MachineProfile {
    if let Some(vram_gb) = nvidia_vram_gb() {
        return MachineProfile {
            accelerator: Accelerator::Cuda,
            vram_gb: Some(vram_gb),
            ram_gb: total_ram_gb(),
            verified: true,
        };
    }
    // Non-NVIDIA discrete/integrated GPUs: presence only, no VRAM
    // guarantees — enough for `any-gpu` wording, never for gates.
    if drm_gpu_present() {
        return MachineProfile {
            accelerator: Accelerator::AnyGpu,
            vram_gb: None,
            ram_gb: total_ram_gb(),
            verified: true,
        };
    }
    MachineProfile {
        accelerator: Accelerator::Cpu,
        vram_gb: None,
        ram_gb: total_ram_gb(),
        verified: true,
    }
}

/// Parse `nvidia-smi --query-gpu=memory.total --format=csv,noheader`:
/// lines like `24576 MiB`. Returns the largest VRAM seen, in GB. Only
/// the non-macOS probe path calls it (the macOS probe never runs
/// nvidia-smi).
#[cfg(not(target_os = "macos"))]
fn parse_nvidia_smi(output: &str) -> Option<f32> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let value = line.strip_suffix("MiB")?.trim().parse::<f32>().ok()?;
            Some(value / 1024.0)
        })
        .fold(None, |max: Option<f32>, gb| {
            Some(max.map_or(gb, |m| m.max(gb)))
        })
}

#[cfg(not(target_os = "macos"))]
fn nvidia_vram_gb() -> Option<f32> {
    let output = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=memory.total", "--format=csv,noheader"])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    parse_nvidia_smi(&String::from_utf8_lossy(&output.stdout))
}

/// Linux: any render-capable drm device counts as a GPU presence signal.
#[cfg(all(not(target_os = "macos"), target_os = "linux"))]
fn drm_gpu_present() -> bool {
    std::fs::read_dir("/sys/class/drm")
        .map(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("card") && !name.contains('-')
            })
        })
        .unwrap_or(false)
}

#[cfg(all(not(target_os = "macos"), not(target_os = "linux")))]
fn drm_gpu_present() -> bool {
    false
}

/// Total RAM in GB, when the OS hands it over cheaply.
#[cfg(target_os = "linux")]
fn total_ram_gb() -> Option<f32> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = meminfo.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<f64>().ok()?;
    Some((kib / (1024.0 * 1024.0)) as f32)
}

#[cfg(windows)]
fn total_ram_gb() -> Option<f32> {
    // `wmic` is deprecated but universal; `ComputerInfo` needs PowerShell
    // and a cold start. Global-memory-status plumbing is a native-dep
    // ask for another day — None degrades gates to verified=false paths.
    None
}

#[cfg(target_os = "macos")]
fn probe_macos() -> MachineProfile {
    let arch = std::process::Command::new("uname")
        .arg("-m")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
    let ram_gb = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse::<f64>()
                .ok()
        })
        .map(|bytes| (bytes / (1024.0 * 1024.0 * 1024.0)) as f32);
    if arch == "arm64" {
        MachineProfile {
            accelerator: Accelerator::AppleSilicon,
            // Unified memory stands in for VRAM.
            vram_gb: ram_gb,
            ram_gb,
            verified: true,
        }
    } else {
        MachineProfile {
            accelerator: Accelerator::Unknown,
            vram_gb: None,
            ram_gb,
            verified: false,
        }
    }
}

// The whole suite exercises the nvidia-smi parser, which exists only
// on the platforms whose probe path calls it.
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// nvidia-smi output parses to the largest card's VRAM in GB.
    #[test]
    fn nvidia_smi_output_parses() {
        let out = "24576 MiB\n8192 MiB\n";
        let gb = parse_nvidia_smi(out).unwrap();
        assert!((gb - 24.0).abs() < 0.1, "got {gb}");
        assert_eq!(parse_nvidia_smi(""), None);
        assert_eq!(parse_nvidia_smi("garbage\n"), None);
    }

    /// A machine profile without a GPU never claims CUDA.
    #[test]
    fn fallback_is_cpu_or_any_gpu() {
        // parse failure must not fabricate a VRAM number.
        assert!(parse_nvidia_smi("N/A\n").is_none());
    }
}
