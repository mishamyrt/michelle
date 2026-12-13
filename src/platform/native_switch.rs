use std::cell::RefCell;

use gpui::{App, Bounds, FocusHandle, Hsla, Pixels, Rgba, SharedString, Size, Window, px, size};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_foundation::NSString;

use super::native_control::{ControlHost, Handler};
use crate::ui::primitives::activation::ActivationHandler;

// native_switch.swift hosts a tinted SwiftUI Toggle. AppKit's NSSwitch
// has no public tint setter. Both entry points run on the main thread.
unsafe extern "C" {
    fn michelle_switch_new(
        host: &ControlHost,
        activate: extern "C" fn(&ControlHost, bool),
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

extern "C" fn activate_switch(host: &ControlHost, proposed: bool) {
    host.activate(usize::from(proposed));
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
    host: Retained<ControlHost>,
    view: Retained<NSView>,
    pub(crate) size: Size<Pixels>,
    pub(crate) focus: FocusHandle,
    state: RefCell<Option<SwitchState>>,
    tooltip: RefCell<Option<SharedString>>,
}

impl NativeSwitch {
    pub(crate) fn new(window: &Window, cx: &mut App) -> Option<Self> {
        let host = ControlHost::attach(window, cx)?;
        host.setPrefersCompactControlSizeMetrics(true);
        // SAFETY: Swift returns a retained NSHostingView and holds a weak
        // reference to this host for synchronous main-thread callbacks.
        let Some(view) =
            (unsafe { Retained::from_raw(michelle_switch_new(&host, activate_switch)) })
        else {
            host.removeFromSuperview();
            return None;
        };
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
        self.host.bind(
            usize::from(state.on),
            focus,
            activate.filter(|_| state.enabled).map(Handler::Toggle),
        );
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
        self.host.place(&self.view, slot, clip, self.size);
    }
}

impl Drop for NativeSwitch {
    fn drop(&mut self) {
        self.host.removeFromSuperview();
    }
}
