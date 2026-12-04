// SPDX-License-Identifier: AGPL-3.0-or-later
// Notification E2E: raise the plain and the clickable notification, then
// watch for the click. Needs a desktop session with a notification server
// (and a human to click, for the second half).
//
//   cargo run -p avoxado-tray --example notification_test
fn main() {
    println!("raising the plain (non-clickable) notification…");
    avoxado_tray::notify(
        "audio-input-microphone",
        "Avoxado plain notification",
        "This one expires on its own — nothing to click.",
        2_000,
    );
    // Let the plain one take the screen first, then ask for the click.
    std::thread::sleep(std::time::Duration::from_millis(500));
    println!("raising the clickable notification — click it within 6 s…");
    let (clicked_tx, clicked_rx) = std::sync::mpsc::channel();
    avoxado_tray::notify_clickable(
        "edit-copy",
        "Avoxado clickable notification",
        "Click this one (or its Open action) to fire the callback.",
        6_000,
        "Confirm click",
        move || {
            let _ = clicked_tx.send(());
        },
    );
    match clicked_rx.recv_timeout(std::time::Duration::from_secs(8)) {
        Ok(()) => println!("CLICK CALLBACK FIRED"),
        Err(_) => println!("no click within the window (deadline + teardown worked)"),
    }
    println!("NOTIFICATION SMOKE DONE");
}
