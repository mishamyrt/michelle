//! A clipped AppKit subview that follows a GPUI form row and its scroll mask.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{App, AsyncWindowContext, Bounds, FocusHandle, Pixels, Size, Window, point, px};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{NSSegmentedControl, NSView};
use objc2_foundation::{NSPoint, NSRect};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::appkit_frame;
use crate::ui::primitives::activation::ActivationHandler;

pub(super) type SelectionHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(Clone)]
pub(super) enum Handler {
    Toggle(ActivationHandler),
    Select(SelectionHandler),
}

pub(super) struct HostState {
    menus: Rc<Cell<usize>>,
    cx: AsyncWindowContext,
    action: RefCell<Option<(usize, FocusHandle, Handler)>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HostState]
    pub(super) struct ControlHost;

    impl ControlHost {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            if self.ivars().menus.get() > 0 {
                return std::ptr::null_mut();
            }
            // SAFETY: AppKit expects an unretained view from hitTest:.
            unsafe { msg_send![super(self), hitTest: point] }
        }

        #[unsafe(method(selectSegment:))]
        fn select_segment(&self, control: &NSSegmentedControl) {
            if let Ok(index) = usize::try_from(control.selectedSegment()) {
                self.activate(index);
            }
        }
    }
);

impl ControlHost {
    pub(super) fn attach(window: &Window, cx: &mut App) -> Option<Retained<Self>> {
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        let mtm = MainThreadMarker::new()?;
        let state = HostState {
            menus: crate::ui::menu::window_menu_activity(window, cx),
            cx: window.to_async(cx),
            action: RefCell::default(),
        };
        // SAFETY: GPUI owns the live AppKit view on the main thread.
        let (parent, host) = unsafe {
            let parent = handle.ns_view.cast::<NSView>().as_ref();
            let host: Retained<Self> = msg_send![
                super(Self::alloc(mtm).set_ivars(state)),
                initWithFrame: NSRect::ZERO
            ];
            (parent, host)
        };
        host.setClipsToBounds(true);
        host.setHidden(true);
        parent.addSubview(&host);
        Some(host)
    }

    pub(super) fn bind(&self, selected: usize, focus: FocusHandle, handler: Option<Handler>) {
        *self.ivars().action.borrow_mut() = handler.map(|handler| (selected, focus, handler));
    }

    pub(super) fn activate(&self, proposed: usize) {
        let state = self.ivars();
        if self.isHidden() || state.menus.get() > 0 {
            return;
        }
        let Some((selected, focus, handler)) = state.action.borrow().clone() else {
            return;
        };
        let _ = state.cx.clone().update(move |window, cx| {
            window.focus(&focus, cx);
            if proposed != selected {
                match handler {
                    Handler::Toggle(activate) => activate(window, cx),
                    Handler::Select(change) => change(proposed, window, cx),
                }
                // A form may reject the proposed state. Reconcile from its owner.
                window.refresh();
            }
        });
    }

    pub(super) fn place(
        &self,
        view: &NSView,
        slot: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        size: Size<Pixels>,
    ) {
        let Some((frame, visible)) = control_bounds(slot, clip, size) else {
            if !self.isHidden() {
                self.setHidden(true);
            }
            return;
        };
        // SAFETY: The host is attached to a live AppKit view on the main thread.
        let Some(parent) = (unsafe { self.superview() }) else {
            return;
        };
        let outer = appkit_frame(visible, parent.bounds().size.height, parent.isFlipped());
        let local = Bounds::new(frame.origin - visible.origin, frame.size);
        let inner = appkit_frame(local, f64::from(visible.size.height), self.isFlipped());
        if self.frame() != outer {
            self.setFrame(outer);
        }
        if view.frame() != inner {
            view.setFrame(inner);
        }
        if self.isHidden() {
            self.setHidden(false);
        }
    }
}

fn control_bounds(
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
    use gpui::size;

    #[test]
    fn native_control_keeps_its_size_when_the_slot_scrolls_out_of_view() {
        let natural = size(px(54.0), px(24.0));
        let clip = Bounds::new(point(px(0.0), px(50.0)), size(px(300.0), px(140.0)));
        let slot = Bounds::new(point(px(200.0), px(30.0)), size(px(54.0), px(24.0)));
        let (frame, visible) = control_bounds(slot, clip, natural).unwrap();
        assert_eq!(frame, slot);
        assert_eq!(visible.origin.y, px(50.0));
        assert_eq!(visible.size.height, px(4.0));
        assert!(
            control_bounds(
                Bounds::new(point(px(200.0), px(26.0)), natural),
                clip,
                natural
            )
            .is_none()
        );
    }
}
