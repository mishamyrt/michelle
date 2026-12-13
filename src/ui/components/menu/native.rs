use gpui::{App, MouseMoveEvent, Pixels, PlatformInput, Point, Window, point, px};
use objc2::{
    MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::NSObjectProtocol, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAttributedStringAttachmentConveniences, NSControlStateValueOn, NSImage,
    NSMenu, NSMenuItem, NSTextAttachment, NSView,
};
use objc2_foundation::{NSAttributedString, NSMutableAttributedString, NSPoint, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{MenuAction, MenuAlign, MenuItem, state::OpenMenu};

mod tracking;
use tracking::ContextMenuTarget;

pub(super) enum MenuPosition {
    Context(Point<Pixels>),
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
    actions: Vec<MenuAction>,
    view: Retained<NSView>,
    location: NSPoint,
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
        view.window()?;
        let target = ContextMenuTarget::new(mtm);
        let mut actions = Vec::new();
        let menu = build_menu(items, &target, &mut actions, cx)?;
        let point = match position {
            MenuPosition::Context(point) | MenuPosition::Dropdown(point, _) => point,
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
        })
    }

    fn track(&self) -> Option<MenuAction> {
        let index = self.target.track(&self.menu, self.location, &self.view)?;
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
    actions: &mut Vec<MenuAction>,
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
                inline_icon,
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
                    if let Some(image) = image {
                        if *inline_icon {
                            set_inline_icon(&entry, &image, label);
                        } else {
                            entry.setImage(Some(&image));
                            if entry.respondsToSelector(sel!(setPreferredImageVisibility:)) {
                                // SAFETY: macOS 27's setter takes NSInteger; 1 is the visible preference.
                                unsafe { msg_send![&*entry, setPreferredImageVisibility: 1_isize] }
                            }
                        }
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

// NSMenuItem.image reserves space on every row, even across separators.
fn set_inline_icon(entry: &NSMenuItem, image: &NSImage, label: &str) {
    let attachment = NSTextAttachment::new();
    attachment.setImage(Some(image));
    let title = NSMutableAttributedString::from_attributed_nsstring(
        &NSAttributedString::attributedStringWithAttachment(&attachment),
    );
    title.appendAttributedString(&NSAttributedString::from_nsstring(&NSString::from_str(
        &format!("  {label}"),
    )));
    entry.setAttributedTitle(Some(&title));
    entry.setAccessibilityLabel(Some(&NSString::from_str(label)));
}
