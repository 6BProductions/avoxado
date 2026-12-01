// SPDX-License-Identifier: AGPL-3.0-or-later
//! Capture smoke test: enumerate input devices, open the default one, and
//! report chunk flow for one second. Run with:
//!
//! ```sh
//! cargo run -p avoxado-audio --features mic --example mic_smoke
//! ```

use std::time::Duration;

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

    let mut chunks = 0u32;
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while std::time::Instant::now() < deadline {
        if let Ok(chunk) = capture.chunks().recv_timeout(Duration::from_millis(100)) {
            let peak = chunk.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            chunks += 1;
            if chunks % 30 == 1 {
                println!("chunk {chunks}: {} samples, peak {peak:.3}", chunk.len());
            }
        }
    }
    println!(
        "captured {chunks} chunks in 1s, dropped={}",
        capture.dropped_chunks()
    );
}
