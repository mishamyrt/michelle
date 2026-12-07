use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{
    App, AsyncWindowContext, Bounds, FocusHandle, Pixels, SharedString, Size, Window, point, px,
    size,
};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::NSObject, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSControlStateValue, NSControlStateValueOff, NSControlStateValueOn, NSSwitch,
    NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::appkit_frame;
use crate::ui::primitives::activation::ActivationHandler;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<Cell<usize>>]
    struct SwitchHost;

    impl SwitchHost {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            if self.ivars().get() > 0 {
                return std::ptr::null_mut();
            }
            // SAFETY: AppKit expects an unretained view from hitTest:.
            unsafe { msg_send![super(self), hitTest: point] }
        }
    }
);

struct SwitchAction {
    activate: ActivationHandler,
    focus: FocusHandle,
    state: NSControlStateValue,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (AsyncWindowContext, RefCell<Option<SwitchAction>>)]
    struct SwitchTarget;

    impl SwitchTarget {
        #[unsafe(method(activate:))]
        fn activate(&self, sender: &NSSwitch) {
            if !sender.isEnabled() || sender.isHiddenOrHasHiddenAncestor() {
                return;
            }
            let (cx, action) = self.ivars();
            let Some((activate, focus)) = action
                .borrow()
                .as_ref()
                .filter(|action| action.state != sender.state())
                .map(|action| (action.activate.clone(), action.focus.clone()))
            else {
                return;
            };
            let _ = cx.clone().update(move |window, cx| {
                window.focus(&focus, cx);
                activate(window, cx);
                // A form may reject the proposed state. Reconcile from its owner.
                window.refresh();
            });
        }
    }
);

/// One AppKit switch for the lifetime of a GPUI element.
pub(crate) struct NativeSwitch {
    host: Retained<SwitchHost>,
    view: Retained<NSSwitch>,
    target: Retained<SwitchTarget>,
    pub(crate) size: Size<Pixels>,
    pub(crate) focus: FocusHandle,
    label: RefCell<Option<SharedString>>,
    tooltip: RefCell<Option<SharedString>>,
}

impl NativeSwitch {
    pub(crate) fn new(window: &Window, cx: &mut App) -> Option<Self> {
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        let mtm = MainThreadMarker::new()?;
        let menus = crate::ui::menu::window_menu_activity(window, cx);
        // SAFETY: GPUI owns the live AppKit view. The switch retains its action target below.
        let (parent, host, target, view) = unsafe {
            let parent = handle.ns_view.cast::<NSView>().as_ref();
            let host: Retained<SwitchHost> = msg_send![
                super(SwitchHost::alloc(mtm).set_ivars(menus)),
                initWithFrame: NSRect::ZERO
            ];
            let target: Retained<SwitchTarget> = msg_send![
                super(
                    SwitchTarget::alloc(mtm).set_ivars((window.to_async(cx), RefCell::default()))
                ),
                init
            ];
            let view = NSSwitch::initWithFrame(NSSwitch::alloc(mtm), NSRect::ZERO);
            view.setTarget(Some(&target));
            view.setAction(Some(sel!(activate:)));
            (parent, host, target, view)
        };
        view.setContinuous(false);
        // Tab and keyboard activation follow the GPUI form's focus order.
        view.setRefusesFirstResponder(true);
        host.setPrefersCompactControlSizeMetrics(true);
        host.setClipsToBounds(true);
        host.setHidden(true);
        host.addSubview(&view);
        parent.addSubview(&host);
        view.sizeToFit();
        let natural_size = view.frame().size;
        Some(Self {
            host,
            view,
            target,
            size: size(
                px(natural_size.width as f32),
                px(natural_size.height as f32),
            ),
            focus: cx.focus_handle(),
            label: RefCell::default(),
            tooltip: RefCell::default(),
        })
    }

    pub(crate) fn update(
        &self,
        on: bool,
        enabled: bool,
        label: &Option<SharedString>,
        tooltip: &Option<SharedString>,
        activate: Option<ActivationHandler>,
        focus: FocusHandle,
    ) {
        let state = if on {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        };
        *self.target.ivars().1.borrow_mut() = activate.map(|activate| SwitchAction {
            activate,
            focus,
            state,
        });
        if self.view.state() != state {
            self.view.setState(state);
        }
        if self.view.isEnabled() != enabled {
            self.view.setEnabled(enabled);
        }
        if *self.label.borrow() != *label {
            let native_label = label.as_ref().map(|text| NSString::from_str(text));
            self.view.setAccessibilityLabel(native_label.as_deref());
            *self.label.borrow_mut() = label.clone();
        }
        if *self.tooltip.borrow() != *tooltip {
            let native_tooltip = tooltip.as_ref().map(|text| NSString::from_str(text));
            self.view.setToolTip(native_tooltip.as_deref());
            *self.tooltip.borrow_mut() = tooltip.clone();
        }
    }

    pub(crate) fn place(&self, slot: Bounds<Pixels>, clip: Bounds<Pixels>, occluded: bool) {
        let Some((frame, visible)) = switch_bounds(slot, clip, self.size).filter(|_| !occluded)
        else {
            if !self.host.isHidden() {
                self.host.setHidden(true);
            }
            return;
        };
        // SAFETY: The host is attached to a live AppKit view on the main thread.
        let Some(parent) = (unsafe { self.host.superview() }) else {
            return;
        };
        let outer = appkit_frame(visible, parent.bounds().size.height, parent.isFlipped());
        let local = Bounds::new(frame.origin - visible.origin, frame.size);
        let inner = appkit_frame(local, f64::from(visible.size.height), self.host.isFlipped());
        if self.host.frame() != outer {
            self.host.setFrame(outer);
        }
        if self.view.frame() != inner {
            self.view.setFrame(inner);
        }
        if self.host.isHidden() {
            self.host.setHidden(false);
        }
    }
}

impl Drop for NativeSwitch {
    fn drop(&mut self) {
        self.host.removeFromSuperview();
    }
}

fn switch_bounds(
    slot: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    natural: Size<Pixels>,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let center = slot.center();
    let frame = Bounds::new(
        point(
            center.x - natural.width / 2.0,
            center.y - natural.height / 2.0,
        ),
        natural,
    );
    let visible = frame.intersect(&slot).intersect(&clip);
    (visible.size.width > px(0.0) && visible.size.height > px(0.0)).then_some((frame, visible))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_switch_keeps_its_size_when_the_slot_scrolls_out_of_view() {
        let natural = size(px(54.0), px(24.0));
        let clip = Bounds::new(point(px(0.0), px(50.0)), size(px(300.0), px(140.0)));
        let slot = Bounds::new(point(px(200.0), px(30.0)), size(px(54.0), px(24.0)));
        let (frame, visible) = switch_bounds(slot, clip, natural).unwrap();
        assert_eq!(frame, slot);
        assert_eq!(visible.origin.y, px(50.0));
        assert_eq!(visible.size.height, px(4.0));
        assert!(
            switch_bounds(
                Bounds::new(point(px(200.0), px(26.0)), natural),
                clip,
                natural
            )
            .is_none()
        );
    }
}
