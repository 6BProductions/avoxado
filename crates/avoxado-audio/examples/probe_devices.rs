// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device probe: capture a few seconds from each plausible input device
//! and report peak levels — finds the device with real signal.
//!
//! ```sh
//! cargo run -p avoxado-audio --features mic --example probe_devices
//! ```

use std::time::{Duration, Instant};

fn probe(name: &str, seconds: u64) {
    match avoxado_audio::Capture::start_named(name) {
        Ok(capture) => {
            let deadline = Instant::now() + Duration::from_secs(seconds);
            let mut peak = 0.0f32;
            let mut frames = 0u32;
            let mut scratch = vec![0.0f32; 512]; // ~32 ms slices
            while Instant::now() < deadline {
                let n = capture.read(&mut scratch);
                if n > 0 {
                    peak = peak.max(scratch[..n].iter().fold(0.0f32, |m, s| m.max(s.abs())));
                    frames += n as u32;
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            println!("{name:<45} peak={peak:.4} frames={frames}");
        }
        Err(e) => println!("{name:<45} FAILED: {e}"),
    }
}

fn main() {
    let names = avoxado_audio::input_device_names().unwrap_or_default();
    // Deduplicate; keep devices that look like real inputs (skip monitors
    // and pseudo-plugins).
    let mut seen = std::collections::HashSet::new();
    let candidates: Vec<&String> = names
        .iter()
        .filter(|n| seen.insert(n.as_str()))
        .filter(|n| {
            !n.contains("Monitor")
                && !n.contains("Discard")
                && !n.contains("Converter")
                && !n.contains("Plugin")
                && !n.contains("JACK")
                && !n.contains("Sound System")
                && !n.contains("Output")
        })
        .collect();

    println!(
        "probing {} candidate input devices (speak now!):",
        candidates.len()
    );
    for name in candidates {
        probe(name, 4);
    }
}
