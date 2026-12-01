// SPDX-License-Identifier: AGPL-3.0-or-later
//! TCC authorization before starting a Core Audio capture stream.

use block2::RcBlock;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};

use crate::{Error, Result};

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static AnyObject;
}

pub(super) fn check_microphone_access() -> Result<()> {
    const NOT_DETERMINED: isize = 0;
    const AUTHORIZED: isize = 3;
    let device = class!(AVCaptureDevice);
    // SAFETY: AVMediaTypeAudio is the framework's immutable value for this media type.
    let media = unsafe { AVMediaTypeAudio };
    // SAFETY: AVCaptureDevice accepts the audio media type and returns an NSInteger status.
    let status: isize = unsafe { msg_send![device, authorizationStatusForMediaType: media] };
    match status {
        AUTHORIZED => Ok(()),
        NOT_DETERMINED => {
            // This also runs on the GUI thread for the Settings meter.
            let complete = RcBlock::new(|_: Bool| {});
            // SAFETY: The selector copies the block and calls it when authorization resolves.
            unsafe {
                let _: () = msg_send![
                    device,
                    requestAccessForMediaType: media,
                    completionHandler: &*complete
                ];
            }
            Err(Error::Capture(
                "allow microphone access in the macOS prompt, then try again".to_owned(),
            ))
        }
        _ => Err(Error::Capture(
            "allow Avoxado in System Settings > Privacy & Security > Microphone".to_owned(),
        )),
    }
}
