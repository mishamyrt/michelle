use std::cell::RefCell;

use gpui::{App, Bounds, FocusHandle, Pixels, SharedString, Size, Window, px, size};
use objc2::{MainThreadOnly, msg_send, rc::Retained, sel};
use objc2_app_kit::{
    NSControlBorderShape, NSControlSize, NSImage, NSSegmentStyle, NSSegmentSwitchTracking,
    NSSegmentedControl,
};
use objc2_foundation::{NSProcessInfo, NSString};

use super::native_control::{ControlHost, Handler, SelectionHandler};

type Item = (SharedString, Option<&'static str>);

pub(crate) struct NativeSegments {
    host: Retained<ControlHost>,
    view: Retained<NSSegmentedControl>,
    items: RefCell<Vec<Item>>,
    pub(crate) focus: FocusHandle,
}

impl NativeSegments {
    pub(crate) fn new(window: &Window, cx: &mut App) -> Option<Self> {
        let host = ControlHost::attach(window, cx)?;
        let view = NSSegmentedControl::new(host.mtm());
        view.setControlSize(NSControlSize::Large);
        view.setTrackingMode(NSSegmentSwitchTracking::SelectOne);
        view.setSegmentStyle(NSSegmentStyle::Rounded);
        view.setBorderShape(NSControlBorderShape::Capsule);
        // The tabs role gives the selected segment a glass lens. Automatic
        // uses the accent-colored value picker even with a capsule border.
        if NSProcessInfo::processInfo()
            .operatingSystemVersion()
            .majorVersion
            >= 27
        {
            // SAFETY: macOS 27 added the public NSSegmentedControl.role property.
            // objc2-app-kit 0.3.2 predates NSSegmentedControlRoleTabs (NSInteger).
            const TABS: isize = 1;
            unsafe {
                let _: () = msg_send![&view, setRole: TABS];
            }
        }
        view.setRefusesFirstResponder(true);
        // SAFETY: the retained host implements selectSegment: for this control.
        unsafe {
            view.setTarget(Some(&host));
            view.setAction(Some(sel!(selectSegment:)));
        }
        host.addSubview(&view);
        Some(Self {
            host,
            view,
            items: RefCell::default(),
            focus: cx.focus_handle(),
        })
    }

    pub(crate) fn configure(
        &self,
        items: impl Iterator<Item = Item> + Clone,
        selected: usize,
    ) -> Size<Pixels> {
        let mut cached = self.items.borrow_mut();
        if !cached.iter().cloned().eq(items.clone()) {
            cached.clear();
            cached.extend(items);
            self.view.setSegmentCount(cached.len() as isize);
            for (index, (label, symbol)) in cached.iter().enumerate() {
                let image = symbol.and_then(|symbol| {
                    NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(symbol),
                        None,
                    )
                });
                self.view
                    .setLabel_forSegment(&NSString::from_str(label), index as isize);
                self.view
                    .setImage_forSegment(image.as_deref(), index as isize);
            }
            self.view.sizeToFit();
        }
        if self.view.selectedSegment() != selected as isize {
            self.view.setSelectedSegment(selected as isize);
        }
        let natural = self.view.frame().size;
        size(px(natural.width as f32), px(natural.height as f32))
    }

    pub(crate) fn place(
        &self,
        slot: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        size: Size<Pixels>,
        selected: usize,
        change: Option<SelectionHandler>,
    ) {
        self.host
            .bind(selected, self.focus.clone(), change.map(Handler::Select));
        self.host.place(&self.view, slot, clip, size);
    }
}

impl Drop for NativeSegments {
    fn drop(&mut self) {
        self.host.removeFromSuperview();
    }
}
