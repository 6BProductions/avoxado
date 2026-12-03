// SPDX-License-Identifier: AGPL-3.0-or-later
//! Capture smoke test: enumerate input devices, open the default one, and
//! report frame flow for one second. Run with:
//!
//! ```sh
//! cargo run -p avoxado-audio --features mic --example mic_smoke
//! ```

use std::time::{Duration, Instant};

fn main() {
    let names = avoxado_audio::input_device_names().unwrap_or_default();
    println!("{} input devices visible", names.len());
    for name in names.iter().take(5) {
        println!("  - {name}");
    }

    let capture = avoxado_audio::Capture::start_default().unwrap_or_else(|e| {
        eprintln!("capture failed: {e}");
        std::process::exit(1);
    });

    let mut frames = 0u32;
    let mut printed_first = false;
    let mut scratch = vec![0.0f32; 512]; // ~32 ms slices
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        let n = capture.read(&mut scratch);
        if n > 0 {
            let peak = scratch[..n].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            frames += n as u32;
            if !printed_first {
                printed_first = true;
                println!("first read: {n} samples, peak {peak:.3}");
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    println!(
        "captured {frames} frames in 1s, dropped={}",
        capture.dropped_chunks()
    );
}
