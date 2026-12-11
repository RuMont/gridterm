//! The Dock icon as a notice that agents wait for the user: a badge with
//! how many, and a bounce when one starts waiting while gridterm is in the
//! background.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
use objc2_foundation::NSString;

/// Whether gridterm is the frontmost application. Main thread only (false
/// elsewhere).
pub(crate) fn app_is_active() -> bool {
    MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive())
}

/// Shows `waiting` on the Dock icon (nothing for zero). Main thread only.
pub(crate) fn set_badge(waiting: usize) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let label = (waiting > 0).then(|| NSString::from_str(&waiting.to_string()));
    NSApplication::sharedApplication(mtm)
        .dockTile()
        .setBadgeLabel(label.as_deref());
}

/// Bounces the Dock icon once; macOS ignores it while the app is active.
pub(crate) fn request_attention() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    NSApplication::sharedApplication(mtm).requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
}
