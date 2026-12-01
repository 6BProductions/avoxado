// SPDX-License-Identifier: AGPL-3.0-or-later
// Clipboard E2E: set via the typer path, read back with xclip.
fn main() {
    avoxado_typer::set_clipboard_text("avoxado clipboard works").unwrap_or_else(|e| {
        eprintln!("set failed: {e}");
        std::process::exit(1);
    });
    let out = match std::process::Command::new("xclip")
        .args(["-selection", "clipboard", "-o"])
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            eprintln!("read clipboard failed: {e}");
            std::process::exit(1);
        }
    };
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    println!("clipboard reads back: {text:?}");
    assert!(
        text.contains("avoxado clipboard works"),
        "clipboard mismatch"
    );
    println!("CLIPBOARD OK");
}
