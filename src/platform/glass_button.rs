use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gpui::{App, AsyncWindowContext, Bounds, Pixels, SharedString, Window};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, runtime::NSObject, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSColor,
    NSControlBorderShape, NSFontWeightRegular, NSGlassEffectView, NSImage,
    NSImageSymbolConfiguration, NSView,
};
use objc2_foundation::{NSData, NSPoint, NSProcessInfo, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(crate) type Activation = Rc<dyn Fn(&mut Window, &mut App)>;

struct ToolbarInput {
    modal: Cell<bool>,
    menus: Rc<Cell<usize>>,
}

impl ToolbarInput {
    fn passes_through(&self) -> bool {
        self.modal.get() || self.menus.get() > 0
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<ToolbarInput>]
    struct ToolbarOverlay;

    impl ToolbarOverlay {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            if self.ivars().passes_through() {
                return std::ptr::null_mut();
            }
            // SAFETY: AppKit expects the unretained hit view from this selector.
            let hit: *mut NSView = unsafe { msg_send![super(self), hitTest: point] };
            if std::ptr::eq(hit, (self as *const Self).cast::<NSView>()) {
                std::ptr::null_mut()
            } else {
                hit
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (AsyncWindowContext, RefCell<Option<Activation>>, Rc<ToolbarInput>)]
    struct ButtonTarget;

    impl ButtonTarget {
        #[unsafe(method(activate:))]
        fn activate(&self, _: &NSButton) {
            let (cx, activation, pass_through) = self.ivars();
            if pass_through.passes_through() {
                return;
            }
            let activation = activation.borrow().clone();
            if let Some(activation) = activation {
                let _ = cx.clone().update(move |window, cx| activation(window, cx));
            }
        }
    }
);

use super::{ToolbarControl as Control, appkit_frame};

pub(crate) struct Toolbar {
    overlay: RefCell<Option<Retained<ToolbarOverlay>>>,
    input: Rc<ToolbarInput>,
    controls: RefCell<HashMap<Control, Rc<GlassControl>>>,
    interactive_glass: bool,
    visible: Cell<u16>,
}

impl Toolbar {
    pub(crate) fn new(window: &Window, cx: &mut App) -> Option<Self> {
        let version = NSProcessInfo::processInfo()
            .operatingSystemVersion()
            .majorVersion;
        (version >= 26).then(|| {
            Self::with_menu_activity(
                crate::ui::menu::window_menu_activity(window, cx),
                version >= 27,
            )
        })
    }

    fn with_menu_activity(menus: Rc<Cell<usize>>, interactive_glass: bool) -> Self {
        Self {
            overlay: RefCell::default(),
            input: Rc::new(ToolbarInput {
                modal: Cell::new(false),
                menus,
            }),
            controls: RefCell::default(),
            interactive_glass,
            visible: Cell::new(0),
        }
    }

    pub(crate) fn control(
        &self,
        id: Control,
        symbol: &str,
        window: &Window,
        cx: &App,
    ) -> Option<Rc<GlassControl>> {
        if let Some(control) = self.controls.borrow().get(&id) {
            control.update_symbol(symbol);
            return Some(control.clone());
        }
        let overlay = self.overlay(window)?;
        let control = Rc::new(GlassControl::new(
            id,
            symbol,
            self.interactive_glass,
            &overlay,
            window,
            cx,
        )?);
        control.set_allowed(self.is_allowed(id));
        self.controls.borrow_mut().insert(id, control.clone());
        Some(control)
    }

    fn overlay(&self, window: &Window) -> Option<Retained<ToolbarOverlay>> {
        let mut overlay = self.overlay.borrow_mut();
        if let Some(view) = overlay.as_ref() {
            return Some(view.clone());
        }
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        let mtm = MainThreadMarker::new()?;
        // SAFETY: GPUI owns the live AppKit view and this runs on its main thread.
        let parent = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let view: Retained<ToolbarOverlay> = unsafe {
            msg_send![
                super(ToolbarOverlay::alloc(mtm).set_ivars(self.input.clone())),
                initWithFrame: parent.bounds()
            ]
        };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        parent.addSubview(&view);
        *overlay = Some(view.clone());
        Some(view)
    }

    pub(crate) fn update(&self, modal: bool, active: impl Fn(Control) -> bool) {
        self.input.modal.set(modal);
        use Control::*;
        for id in [
            Sidebar,
            ShowSidebar,
            NewChat,
            OpenPanel,
            ClosePanel,
            AddSurface,
            Environment,
            Editor,
            SettingsHistory,
        ] {
            self.show_control(id, active(id));
        }
    }

    pub(crate) fn is_allowed(&self, id: Control) -> bool {
        self.visible.get() & (1 << (id as u8)) != 0
    }

    fn show_control(&self, id: Control, active: bool) {
        let mask = 1 << (id as u8);
        self.visible.set(if active {
            self.visible.get() | mask
        } else {
            self.visible.get() & !mask
        });
        if let Some(control) = self.controls.borrow().get(&id) {
            control.set_allowed(active);
        }
    }
}

impl Drop for Toolbar {
    fn drop(&mut self) {
        if let Some(overlay) = self.overlay.get_mut().take() {
            overlay.removeFromSuperview();
        }
    }
}

struct Button {
    view: Retained<NSButton>,
    target: Retained<ButtonTarget>,
    label: RefCell<SharedString>,
}

impl Button {
    fn new(image: &NSImage, parent: &ToolbarOverlay, window: &Window, cx: &App) -> Self {
        let mtm = parent.mtm();
        // SAFETY: the target implements the selector and is retained alongside the button.
        let (target, view) = unsafe {
            let target: Retained<ButtonTarget> = msg_send![
                super(ButtonTarget::alloc(mtm).set_ivars((
                    window.to_async(cx),
                    RefCell::default(),
                    parent.ivars().clone()
                ))),
                init
            ];
            let view = NSButton::buttonWithImage_target_action(
                image,
                Some(&target),
                Some(sel!(activate:)),
                mtm,
            );
            (target, view)
        };
        // SAFETY: AppKit exports this immutable font weight.
        let weight = unsafe { NSFontWeightRegular };
        let symbol = NSImageSymbolConfiguration::configurationWithPointSize_weight(18.0, weight);
        view.setSymbolConfiguration(Some(&symbol));
        // The layout slot participates in GPUI's keyboard focus order.
        view.setRefusesFirstResponder(true);
        Self {
            view,
            target,
            label: RefCell::default(),
        }
    }

    fn update(&self, label: &SharedString, activation: Activation) {
        *self.target.ivars().1.borrow_mut() = Some(activation);
        if *self.label.borrow() != *label {
            let text = NSString::from_str(label.as_ref());
            self.view.setToolTip(Some(&text));
            self.view.setAccessibilityLabel(Some(&text));
            *self.label.borrow_mut() = label.clone();
        }
    }
}

struct SplitPill {
    primary: Button,
    content: Retained<NSView>,
    separator: Retained<NSView>,
    separator_height: f64,
    image_id: Cell<Option<u64>>,
}

pub(crate) struct GlassControl {
    view: Retained<NSView>,
    button: Button,
    split: Option<SplitPill>,
    symbol: RefCell<String>,
    allowed: Cell<bool>,
    placed: Cell<bool>,
}

impl GlassControl {
    fn new(
        id: Control,
        symbol: &str,
        interactive_glass: bool,
        parent: &ToolbarOverlay,
        window: &Window,
        cx: &App,
    ) -> Option<Self> {
        let mtm = parent.mtm();
        let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        )?;
        let button = Button::new(&icon, parent, window, cx);
        let (view, split) = if matches!(id, Control::Editor | Control::SettingsHistory) {
            let glass = NSGlassEffectView::new(mtm);
            glass.setCornerRadius(18.0);
            if interactive_glass {
                // SAFETY: this public selector is available starting with macOS 27.
                unsafe {
                    let _: () = msg_send![&glass, setEffectIsInteractive: true];
                }
            }
            let content = NSView::new(mtm);
            let primary_icon = if id == Control::SettingsHistory {
                NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("chevron.left"),
                    None,
                )?
            } else {
                icon.clone()
            };
            let primary = Button::new(&primary_icon, parent, window, cx);
            primary.view.setBordered(false);
            button.view.setBordered(false);
            let separator = NSView::new(mtm);
            separator.setWantsLayer(true);
            if let Some(layer) = separator.layer() {
                layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
            }
            content.addSubview(&primary.view);
            content.addSubview(&separator);
            content.addSubview(&button.view);
            glass.setContentView(Some(&content));
            (
                Retained::into_super(glass),
                Some(SplitPill {
                    primary,
                    content,
                    separator,
                    separator_height: if id == Control::SettingsHistory {
                        20.0
                    } else {
                        12.0
                    },
                    image_id: Cell::new(None),
                }),
            )
        } else {
            button.view.setBezelStyle(NSBezelStyle::Glass);
            button.view.setBorderShape(NSControlBorderShape::Circle);
            (button.view.clone().into_super().into_super(), None)
        };
        view.setHidden(true);
        parent.addSubview(&view);
        Some(Self {
            view,
            button,
            split,
            symbol: RefCell::new(symbol.to_owned()),
            allowed: Cell::new(false),
            placed: Cell::new(false),
        })
    }

    fn update_symbol(&self, symbol: &str) {
        if self.symbol.borrow().as_str() != symbol {
            if let Some(icon) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(symbol),
                None,
            ) {
                self.button.view.setImage(Some(&icon));
            }
            *self.symbol.borrow_mut() = symbol.to_owned();
        }
    }

    fn set_allowed(&self, allowed: bool) {
        if self.allowed.replace(allowed) != allowed {
            if !allowed {
                self.placed.set(false);
            }
            self.update_visibility();
        }
    }

    fn update_visibility(&self) {
        let hidden = !self.allowed.get() || !self.placed.get();
        if self.view.isHidden() != hidden {
            self.view.setHidden(hidden);
        }
    }

    pub(crate) fn place(
        &self,
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        label: &SharedString,
        activate: Activation,
    ) {
        // The AppKit overlay sits outside GPUI's clip. Reveal the button only
        // once its whole slot fits inside the sliding pane.
        if !bounds.is_contained_within(&clip) {
            self.placed.set(false);
            self.update_visibility();
            return;
        }
        self.button.update(label, activate);
        self.place_view(bounds);
    }

    pub(crate) fn place_editor(
        &self,
        bounds: Bounds<Pixels>,
        image: &gpui::Image,
        open_label: &SharedString,
        open: Activation,
        choose_label: &SharedString,
        choose: Activation,
    ) {
        let Some(editor) = &self.split else { return };
        editor.primary.update(open_label, open);
        self.button.update(choose_label, choose);
        if editor.image_id.get() != Some(image.id()) {
            let icon = NSData::with_bytes(&image.bytes);
            if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &icon) {
                icon.setSize(NSSize::new(24.0, 24.0));
                editor.primary.view.setImage(Some(&icon));
            }
            editor.image_id.set(Some(image.id()));
        }
        self.place_view(bounds);
    }

    pub(crate) fn place_history(
        &self,
        bounds: Bounds<Pixels>,
        actions: [(&SharedString, bool, Activation); 2],
    ) {
        let Some(split) = &self.split else { return };
        for (button, (label, enabled, activate)) in
            [&split.primary, &self.button].into_iter().zip(actions)
        {
            button.update(label, activate);
            if button.view.isEnabled() != enabled {
                button.view.setEnabled(enabled);
            }
        }
        self.place_view(bounds);
    }

    fn place_view(&self, bounds: Bounds<Pixels>) {
        // SAFETY: the button is attached and laid out on the AppKit main thread.
        let Some(parent) = (unsafe { self.view.superview() }) else {
            return;
        };
        let frame = appkit_frame(bounds, parent.bounds().size.height, parent.isFlipped());
        if self.view.frame() != frame {
            self.view.setFrame(frame);
            if let Some(split) = &self.split {
                let NSSize { width, height } = frame.size;
                let half = width / 2.0;
                split.content.setFrame(rect(0.0, 0.0, width, height));
                split.primary.view.setFrame(rect(0.0, 0.0, half, height));
                self.button.view.setFrame(rect(half, 0.0, half, height));
                let line = split.separator_height;
                split
                    .separator
                    .setFrame(rect(half - 0.5, (height - line) / 2.0, 1.0, line));
            }
        }
        self.placed.set(true);
        self.update_visibility();
    }
}

impl Drop for GlassControl {
    fn drop(&mut self) {
        self.view.removeFromSuperview();
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn open_menu_blocks_toolbar_input_and_preserves_visibility() {
        let activity = Rc::new(Cell::new(0));
        let toolbar = Toolbar::with_menu_activity(activity.clone(), false);
        let visible = |control| control == Control::Editor;
        for count in [0, 1, 0] {
            activity.set(count);
            toolbar.update(false, visible);
            assert!(toolbar.is_allowed(Control::Editor));
            assert_eq!(toolbar.input.passes_through(), count != 0);
        }
    }

    #[test]
    fn glass_button_uses_the_layout_slot_in_either_view_orientation() {
        let slot = Bounds::new(point(px(714.0), px(8.0)), size(px(36.0), px(36.0)));
        assert_eq!(
            appkit_frame(slot, 600.0, true),
            rect(714.0, 8.0, 36.0, 36.0)
        );
        assert_eq!(
            appkit_frame(slot, 600.0, false),
            rect(714.0, 556.0, 36.0, 36.0)
        );
    }
}
