use std::{cell::Cell, rc::Rc};

use gpui::{App, MouseMoveEvent, Pixels, PlatformInput, Point, Window, point, px};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOn, NSEvent, NSEventType, NSImage, NSMenu, NSMenuItem, NSView,
};
use objc2_foundation::{NSPoint, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{MenuAlign, MenuItem, state::OpenMenu};

type Action = Rc<dyn Fn(&mut Window, &mut App)>;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<usize>>]
    struct ContextMenuTarget;

    impl ContextMenuTarget {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            self.ivars().set(usize::try_from(item.tag()).ok());
        }
    }
);

pub(super) enum MenuPosition {
    Context(Point<Pixels>, bool),
    Dropdown(Point<Pixels>, MenuAlign),
}

pub(super) fn show(
    items: &[MenuItem],
    position: MenuPosition,
    window: &Window,
    cx: &mut App,
) -> bool {
    let dropdown = matches!(position, MenuPosition::Dropdown(..));
    let Some(menu) = NativeMenu::new(items, position, window, cx) else {
        return false;
    };
    let activity = OpenMenu::new(window, cx);
    // AppKit runs a nested event loop. Enter it after GPUI has released
    // its App/Window borrows, then dispatch the choice back into GPUI.
    window
        .spawn(cx, async move |cx| {
            if cx.update(|_, _| ()).is_err() {
                return;
            }
            activity.mount();
            let action = menu.track();
            drop(activity);
            let _ = cx.update(|window, cx| {
                if dropdown && !window.last_input_was_keyboard() {
                    menu.sync_hover(window, cx);
                }
                if let Some(action) = action {
                    action(window, cx);
                }
            });
        })
        .detach();
    true
}

struct NativeMenu {
    menu: Retained<NSMenu>,
    target: Retained<ContextMenuTarget>,
    actions: Vec<Action>,
    view: Retained<NSView>,
    location: NSPoint,
    event: Option<Retained<NSEvent>>,
}

impl NativeMenu {
    fn new(
        items: &[MenuItem],
        position: MenuPosition,
        window: &Window,
        cx: &mut App,
    ) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: GPUI owns a live NSView and this runs on the main thread.
        let view = unsafe { Retained::retain(handle.ns_view.cast::<NSView>().as_ptr()) }?;
        let native_window = view.window()?;
        let event = matches!(position, MenuPosition::Context(_, true))
            .then(|| NSApplication::sharedApplication(mtm).currentEvent())
            .flatten()
            .filter(|event| {
                matches!(
                    event.r#type(),
                    NSEventType::RightMouseDown | NSEventType::LeftMouseDown
                ) && event.windowNumber() == native_window.windowNumber()
            });
        // SAFETY: Initialize the target's NSObject superclass with its ivars set.
        let target: Retained<ContextMenuTarget> = unsafe {
            msg_send![
                super(ContextMenuTarget::alloc(mtm).set_ivars(Cell::new(None))),
                init
            ]
        };
        let mut actions = Vec::new();
        let menu = build_menu(items, &target, &mut actions, cx)?;
        let point = match position {
            MenuPosition::Context(point, _) | MenuPosition::Dropdown(point, _) => point,
        };
        let mut x = f64::from(point.x);
        let mut y = f64::from(point.y);
        if let MenuPosition::Dropdown(_, align) = position {
            let size = menu.size();
            if align.above() {
                y -= size.height;
            }
            if align.right_aligned() {
                x -= size.width;
            }
        }
        let bounds = view.bounds();
        let location = NSPoint::new(
            bounds.origin.x + x,
            bounds.origin.y
                + if view.isFlipped() {
                    y
                } else {
                    bounds.size.height - y
                },
        );
        Some(Self {
            menu,
            target,
            actions,
            view,
            location,
            event,
        })
    }

    fn track(&self) -> Option<Action> {
        if let Some(event) = &self.event {
            NSMenu::popUpContextMenu_withEvent_forView(&self.menu, event, &self.view);
        } else {
            self.menu.popUpMenuPositioningItem_atLocation_inView(
                None,
                self.location,
                Some(&self.view),
            );
        }
        let index = self.target.ivars().get()?;
        debug_assert!(index < self.actions.len());
        self.actions.get(index).cloned()
    }

    fn sync_hover(&self, window: &mut Window, cx: &mut App) {
        let Some(native_window) = self.view.window() else {
            return;
        };
        // AppKit consumes pointer motion while the menu tracks.
        let cursor = native_window.mouseLocationOutsideOfEventStream();
        let position = point(
            px(cursor.x as f32),
            window.viewport_size().height - px(cursor.y as f32),
        );
        if position != window.mouse_position() {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    modifiers: window.modifiers(),
                    pressed_button: None,
                }),
                cx,
            );
        }
    }
}

fn build_menu(
    items: &[MenuItem],
    target: &ContextMenuTarget,
    actions: &mut Vec<Action>,
    cx: &mut App,
) -> Option<Retained<NSMenu>> {
    let mtm = target.mtm();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for item in items {
        let entry = NSMenuItem::new(mtm);
        match item {
            MenuItem::Entry {
                label,
                tooltip,
                icon,
                image: None,
                selected,
                disabled,
                on_click,
            } => {
                entry.setTitle(&NSString::from_str(label));
                entry.setToolTip(
                    tooltip
                        .as_ref()
                        .map(|text| NSString::from_str(text))
                        .as_deref(),
                );
                if let Some(icon) = icon {
                    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(icon),
                        None,
                    );
                    entry.setImage(image.as_deref());
                    if image.is_some()
                        && entry.respondsToSelector(sel!(setPreferredImageVisibility:))
                    {
                        // SAFETY: macOS 27's setter takes NSInteger; 1 is the visible preference.
                        unsafe { msg_send![&*entry, setPreferredImageVisibility: 1_isize] }
                    }
                }
                if *selected {
                    entry.setState(NSControlStateValueOn);
                }
                entry.setEnabled(!disabled);
                if !disabled {
                    entry.setTag(actions.len() as isize);
                    actions.push(on_click.clone());
                    // SAFETY: The target implements choose: and outlives native tracking.
                    unsafe {
                        entry.setTarget(Some(target));
                        entry.setAction(Some(sel!(choose:)));
                    }
                }
            }
            MenuItem::Submenu {
                label,
                value,
                items,
            } => {
                let title = value.as_ref().map_or_else(
                    || NSString::from_str(label),
                    |value| NSString::from_str(&format!("{label} — {value}")),
                );
                entry.setTitle(&title);
                let submenu = build_menu(&items(cx), target, actions, cx)?;
                entry.setSubmenu(Some(&submenu));
            }
            MenuItem::Header(label) => {
                entry.setTitle(&NSString::from_str(label));
                entry.setEnabled(false);
            }
            MenuItem::Separator => {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            }
            MenuItem::Custom { .. } | MenuItem::Entry { image: Some(_), .. } => return None,
        }
        menu.addItem(&entry);
    }
    Some(menu)
}
