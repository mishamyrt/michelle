use std::cell::Cell;

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::NSObject,
};
use objc2_app_kit::{NSMenu, NSMenuItem, NSView};
use objc2_foundation::NSPoint;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<usize>>]
    pub(super) struct ContextMenuTarget;

    impl ContextMenuTarget {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            self.ivars().set(usize::try_from(item.tag()).ok());
        }
    }
);

impl ContextMenuTarget {
    pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: Initialize the target's NSObject superclass with its ivars set.
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(Cell::new(None))), init] }
    }

    pub(super) fn track(&self, menu: &NSMenu, location: NSPoint, view: &NSView) -> Option<usize> {
        // Event-based context menus let AppKit append AutoFill from the first
        // responder, even if the click was outside that text field.
        menu.popUpMenuPositioningItem_atLocation_inView(None, location, Some(view));
        self.ivars().take()
    }
}
