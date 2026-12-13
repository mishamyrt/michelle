//! Exercise the real AppKit run loop on the process main thread.
use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use gpui_platform_apple::display_link::DisplayLink;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEventTrackingRunLoopMode, NSMenu, NSMenuItem, NSScreen,
    NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSArray, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, ns_string};
use std::cell::Cell;
use std::rc::Rc;

#[path = "../src/platform/alert.rs"]
mod alert;

#[path = "../src/ui/components/menu/native/tracking.rs"]
mod tracking;

fn main() {
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
    only_remove_is_destructive(mtm);
    let screens = NSScreen::screens(mtm);
    if screens.is_empty() {
        eprintln!("Skipping AppKit checks without a display");
        return;
    }
    for screen in screens.iter() {
        display_link_during_menu_tracking(mtm, &screen);
    }
    focused_field_does_not_add_autofill(mtm);
}

fn only_remove_is_destructive(mtm: MainThreadMarker) {
    let alert = alert::destructive_alert(mtm, "Remove project?", "Details", "Отмена", "Удалить");
    let buttons = alert.buttons();
    let cancel = buttons.objectAtIndex(0);
    let remove = buttons.objectAtIndex(1);
    assert!(!cancel.hasDestructiveAction());
    assert_eq!(cancel.tag(), 0);
    assert_eq!(cancel.keyEquivalent().to_string(), "\u{1b}");
    assert!(remove.hasDestructiveAction());
    assert_eq!(remove.tag(), 1);
    assert!(remove.keyEquivalent().is_empty());
}

fn display_link_during_menu_tracking(mtm: MainThreadMarker, screen: &NSScreen) {
    let create = |target: &objc2::runtime::AnyObject, selector| {
        // SAFETY: DisplayLink supplies the matching selector and target.
        unsafe { screen.displayLinkWithTarget_selector(target, selector) }
    };
    let wait = |seconds| {
        NSRunLoop::mainRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds))
    };
    let frames = Rc::new(Cell::new(0));
    let count = frames.clone();
    let mut link = DisplayLink::new_paused(mtm, create, move || count.set(count.get() + 1));
    wait(0.05);
    assert_eq!(frames.get(), 0);

    // A native menu enters event tracking from a GPUI task on the main queue.
    // Running this loop directly on the test thread would miss the queue stall.
    let during = Rc::new(Cell::new(0));
    let counters = MainThreadBound::new((frames.clone(), during.clone()), mtm);
    link.set_paused(false);
    DispatchQueue::main().exec_async(move || {
        let (frames, during) = counters.get(MainThreadMarker::new().unwrap());
        let until = NSDate::dateWithTimeIntervalSinceNow(0.2);
        let start = frames.get();
        while until.timeIntervalSinceNow() > 0.0 {
            // SAFETY: AppKit exports this immutable run-loop mode.
            NSRunLoop::mainRunLoop()
                .runMode_beforeDate(unsafe { NSEventTrackingRunLoopMode }, &until);
        }
        during.set(frames.get() - start);
    });
    wait(0.3);
    assert!(
        during.get() >= 2,
        "display link stalled during menu tracking"
    );
    println!(
        "{} Hz: {} callbacks in 200 ms of tracking",
        screen.maximumFramesPerSecond(),
        during.get()
    );

    link.set_paused(true);
    frames.set(0);
    wait(0.05);
    assert_eq!(frames.get(), 0);
    link.recreate(create);
    frames.set(0);
    wait(0.05);
    assert_eq!(frames.get(), 0);
    link.set_paused(false);
    wait(0.1);
    assert!(frames.get() > 0);
    link.recreate(create);
    frames.set(0);
    wait(0.1);
    assert!(frames.get() > 0);
    link.invalidate();
    frames.set(0);
    wait(0.05);
    assert_eq!(frames.get(), 0);
}

// A hidden window may not qualify for system AutoFill suggestions. Also verify
// the explicit popup path so switching back to event-based menus fails here.
define_class!(
    #[unsafe(super(NSMenu))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<bool>]
    struct TestMenu;

    impl TestMenu {
        #[unsafe(method(popUpMenuPositioningItem:atLocation:inView:))]
        fn popup(&self, item: Option<&NSMenuItem>, location: NSPoint, view: Option<&NSView>) -> bool {
            self.ivars().set(true);
            // SAFETY: Forward the original arguments to NSMenu's implementation.
            unsafe { msg_send![super(self), popUpMenuPositioningItem: item, atLocation: location, inView: view] }
        }
    }
);

fn focused_field_does_not_add_autofill(mtm: MainThreadMarker) {
    // SAFETY: This hidden window stays owned by the test and never releases itself.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(320., 180.)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    let view = window.contentView().unwrap();
    let field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        NSRect::new(NSPoint::new(10., 10.), NSSize::new(180., 40.)),
    );
    view.addSubview(&field);
    assert!(window.makeFirstResponder(Some(&field)));

    for point in [NSPoint::new(20., 20.), NSPoint::new(240., 100.)] {
        assert!(field.currentEditor().is_some());
        let target = tracking::ContextMenuTarget::new(mtm);
        // SAFETY: Set the flag before initializing the NSMenu superclass.
        let menu: Retained<TestMenu> = unsafe {
            msg_send![
                super(TestMenu::alloc(mtm).set_ivars(Cell::new(false))),
                init
            ]
        };
        menu.setAutoenablesItems(false);
        let item = NSMenuItem::new(mtm);
        item.setTitle(ns_string!("Copy"));
        menu.addItem(&item);

        // Inspect the native items during tracking, before AppKit removes any additions.
        let titles = Rc::new(Cell::new(Vec::new()));
        let observed = titles.clone();
        let popup = menu.clone();
        let inspect = RcBlock::new(move || {
            observed.set(
                popup
                    .itemArray()
                    .iter()
                    .map(|item| item.title().to_string())
                    .collect::<Vec<_>>(),
            );
            popup.cancelTrackingWithoutAnimation();
        });
        // SAFETY: The main run loop owns the block and its captures until delivery.
        unsafe {
            NSRunLoop::mainRunLoop().performInModes_block(
                &NSArray::from_slice(&[NSEventTrackingRunLoopMode]),
                &inspect,
            );
        }
        assert_eq!(target.track(&menu, point, &view), None);
        assert!(menu.ivars().get(), "expected an explicit AppKit popup");
        assert_eq!(
            titles.take(),
            ["Copy"],
            "unexpected native items at {point:?}"
        );
    }
}
