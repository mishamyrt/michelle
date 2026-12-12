use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{
    App, AsyncWindowContext, Bounds, FocusHandle, Hsla, Pixels, Rgba, SharedString, Size, Window,
    point, px, size,
};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::appkit_frame;
use crate::ui::primitives::activation::ActivationHandler;

// native_switch.swift hosts a tinted SwiftUI Toggle. AppKit's NSSwitch
// has no public tint setter. Both entry points run on the main thread.
unsafe extern "C" {
    fn michelle_switch_new(
        host: &SwitchHost,
        activate: extern "C" fn(&SwitchHost, bool),
    ) -> *mut NSView;
    fn michelle_switch_update(
        view: &NSView,
        on: bool,
        enabled: bool,
        label: Option<&NSString>,
        red: f32,
        green: f32,
        blue: f32,
        alpha: f32,
    );
}

struct SwitchHostState {
    menus: Rc<Cell<usize>>,
    cx: AsyncWindowContext,
    action: RefCell<Option<SwitchAction>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SwitchHostState]
    struct SwitchHost;

    impl SwitchHost {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            if self.ivars().menus.get() > 0 {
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
    on: bool,
}

extern "C" fn activate_switch(host: &SwitchHost, proposed: bool) {
    let state = host.ivars();
    let Some((activate, focus)) = state
        .action
        .borrow()
        .as_ref()
        .filter(|action| action.on != proposed)
        .map(|action| (action.activate.clone(), action.focus.clone()))
    else {
        return;
    };
    let _ = state.cx.clone().update(move |window, cx| {
        window.focus(&focus, cx);
        activate(window, cx);
        // A form may reject the proposed state. Reconcile from its owner.
        window.refresh();
    });
}

#[derive(PartialEq)]
pub(crate) struct SwitchState {
    pub(crate) on: bool,
    pub(crate) enabled: bool,
    pub(crate) accent: Hsla,
    pub(crate) label: Option<SharedString>,
}

/// One AppKit switch for the lifetime of a GPUI element.
pub(crate) struct NativeSwitch {
    host: Retained<SwitchHost>,
    view: Retained<NSView>,
    pub(crate) size: Size<Pixels>,
    pub(crate) focus: FocusHandle,
    state: RefCell<Option<SwitchState>>,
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
        let state = SwitchHostState {
            menus,
            cx: window.to_async(cx),
            action: RefCell::default(),
        };
        // SAFETY: GPUI owns the live AppKit view on the main thread.
        let (parent, host) = unsafe {
            let parent = handle.ns_view.cast::<NSView>().as_ref();
            let host: Retained<SwitchHost> = msg_send![
                super(SwitchHost::alloc(mtm).set_ivars(state)),
                initWithFrame: NSRect::ZERO
            ];
            (parent, host)
        };
        host.setPrefersCompactControlSizeMetrics(true);
        host.setClipsToBounds(true);
        host.setHidden(true);
        // SAFETY: Swift returns a retained NSHostingView and holds a weak
        // reference to this host for synchronous main-thread callbacks.
        let view = unsafe { Retained::from_raw(michelle_switch_new(&host, activate_switch))? };
        parent.addSubview(&host);
        let natural_size = view.frame().size;
        Some(Self {
            host,
            view,
            size: size(
                px(natural_size.width as f32),
                px(natural_size.height as f32),
            ),
            focus: cx.focus_handle(),
            state: RefCell::default(),
            tooltip: RefCell::default(),
        })
    }

    pub(crate) fn update(
        &self,
        state: SwitchState,
        tooltip: &Option<SharedString>,
        activate: Option<ActivationHandler>,
        focus: FocusHandle,
    ) {
        *self.host.ivars().action.borrow_mut() =
            activate
                .filter(|_| state.enabled)
                .map(|activate| SwitchAction {
                    activate,
                    focus,
                    on: state.on,
                });
        if self.state.borrow().as_ref() != Some(&state) {
            let label = state.label.as_ref().map(|text| NSString::from_str(text));
            let color = Rgba::from(state.accent);
            // SAFETY: This is the live hosting view returned by michelle_switch_new.
            unsafe {
                michelle_switch_update(
                    &self.view,
                    state.on,
                    state.enabled,
                    label.as_deref(),
                    color.r,
                    color.g,
                    color.b,
                    color.a,
                );
            }
            *self.state.borrow_mut() = Some(state);
        }
        if *self.tooltip.borrow() != *tooltip {
            let native_tooltip = tooltip.as_ref().map(|text| NSString::from_str(text));
            self.view.setToolTip(native_tooltip.as_deref());
            *self.tooltip.borrow_mut() = tooltip.clone();
        }
    }

    pub(crate) fn place(&self, slot: Bounds<Pixels>, clip: Bounds<Pixels>) {
        let Some((frame, visible)) = switch_bounds(slot, clip, self.size) else {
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
