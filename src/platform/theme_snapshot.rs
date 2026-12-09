use block2::RcBlock;
use objc2::{
    MainThreadMarker, MainThreadOnly, class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyObject, Bool},
};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSRect, NSSize};
use objc2_quartz_core::CALayer;
use smol::channel::{self, Receiver};

use super::theme_snapshot_renderer::{SnapshotLoader, WindowSnapshot};

#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}

pub(super) struct SnapshotWindow {
    window: Retained<NSWindow>,
    pub(super) layer: Retained<CALayer>,
}

impl SnapshotWindow {
    pub(super) fn above(view: &NSView, main_thread: MainThreadMarker) -> Option<Self> {
        let parent = view.window()?;
        let bounds = view.convertRect_toView(view.bounds(), None);
        let frame = parent.convertRectToScreen(bounds);
        // A child window composes above the entire parent, including Liquid Glass.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main_thread),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
        let content = window.contentView()?;
        content.setWantsLayer(true);
        let layer = content.layer()?;
        // The freshly created window has no parent and this runs on the main thread.
        unsafe { parent.addChildWindow_ordered(&window, NSWindowOrderingMode::Above) };
        Some(Self { window, layer })
    }
}

impl Drop for SnapshotWindow {
    fn drop(&mut self) {
        if let Some(parent) = self.window.parentWindow() {
            parent.removeChildWindow(&self.window);
        }
        self.window.orderOut(None);
    }
}

pub(super) fn capture(
    window_number: u32,
    bounds: NSRect,
    drawable_size: NSSize,
    loader: SnapshotLoader,
) -> Receiver<Option<WindowSnapshot>> {
    let (result, snapshot) = channel::bounded(1);
    let handler = RcBlock::new(move |content: *mut AnyObject, _: *mut AnyObject| {
        // ScreenCaptureKit invokes both completion blocks on its own queues.
        unsafe {
            let Some(content) = content.as_ref() else {
                return;
            };
            let windows: Retained<NSArray<AnyObject>> = msg_send![content, windows];
            let Some(window) = windows.iter().find(|window| {
                let number: u32 = msg_send![&**window, windowID];
                number == window_number
            }) else {
                return;
            };
            let filter: Allocated<AnyObject> = msg_send![class!(SCContentFilter), alloc];
            let filter: Retained<AnyObject> =
                msg_send![filter, initWithDesktopIndependentWindow: &*window];
            let capture_bounds: NSRect = msg_send![&filter, contentRect];
            if (capture_bounds.size.width - bounds.size.width).abs() > 1.0
                || (capture_bounds.size.height - bounds.size.height).abs() > 1.0
            {
                return;
            }
            let configuration: Retained<AnyObject> =
                msg_send![class!(SCScreenshotConfiguration), new];
            let width = drawable_size.width.ceil() as isize;
            let height = drawable_size.height.ceil() as isize;
            let _: () = msg_send![&configuration, setWidth: width];
            let _: () = msg_send![&configuration, setHeight: height];
            let _: () = msg_send![&configuration, setShowsCursor: Bool::NO];
            let _: () = msg_send![&configuration, setIgnoreShadows: Bool::YES];
            let _: () = msg_send![&configuration, setIncludeChildWindows: Bool::NO];
            let result = result.clone();
            let loader = loader.clone();
            let captured = RcBlock::new(move |output: *mut AnyObject, _: *mut AnyObject| {
                let snapshot = output.as_ref().and_then(|output| {
                    let image: *mut CGImage = msg_send![output, sdrImage];
                    loader.load(image.as_ref()?)
                });
                let _ = result.try_send(snapshot);
            });
            let _: () = msg_send![class!(SCScreenshotManager), captureScreenshotWithFilter: &*filter, configuration: &*configuration, completionHandler: &*captured];
        }
    });
    // The current-process query and the window-ID match limit capture to our own window.
    unsafe {
        let _: () = msg_send![class!(SCShareableContent), getCurrentProcessShareableContentWithCompletionHandler: &*handler];
    }
    snapshot
}
