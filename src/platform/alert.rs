use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSAlert, NSAlertStyle};
use objc2_foundation::{NSString, ns_string};

/// Keep the same response indices as GPUI's two-button prompt.
pub(super) fn destructive_alert(
    mtm: MainThreadMarker,
    title: &str,
    detail: &str,
    cancel: &str,
    action: &str,
) -> Retained<NSAlert> {
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(detail));

    let cancel = alert.addButtonWithTitle(&NSString::from_str(cancel));
    cancel.setTag(0);
    cancel.setKeyEquivalent(ns_string!("\u{1b}"));
    let action = alert.addButtonWithTitle(&NSString::from_str(action));
    action.setTag(1);
    action.setHasDestructiveAction(true);
    alert
}
