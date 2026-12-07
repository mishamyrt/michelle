use super::state::MenuItems;
use super::*;

/// A zero-cost canvas that records its parent's bounds into the handle.
///
/// `inset_0` rather than `size_full`: an absolutely positioned child sizes
/// against its containing block, so `size_full` inside a padded trigger reports
/// the *content* box and the menu ends up indented by the trigger's padding.
fn trigger_probe(
    handle: &ContextMenuHandle,
    item_builder: Option<std::rc::Weak<MenuItems>>,
) -> impl IntoElement {
    let bounds = handle.trigger_bounds.clone();
    let state = item_builder.as_ref().map(|_| handle.state.clone());
    canvas(
        move |probe: Bounds<Pixels>, _, _| {
            bounds.set(Some(probe));
            if let Some(state) = state {
                state.borrow_mut().item_builder = item_builder;
            }
        },
        |_, _, _, _| (),
    )
    .absolute()
    .inset_0()
}

/// A dropdown menu anchored under its trigger, toggled by a left click.
///
/// Unlike a context menu it aligns to the trigger rather than the pointer, so
/// the handle carries the trigger's last-known bounds. Those are a frame old,
/// which is invisible in practice: a trigger does not move between the click
/// and the menu appearing.
pub fn dropdown_menu<E>(
    trigger: E,
    id: impl Into<ElementId>,
    handle: &ContextMenuHandle,
    align: MenuAlign,
    items: impl Fn(&mut App) -> Vec<MenuItem> + 'static,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    dropdown_surface(trigger, id, handle, align, true, Rc::new(items), false)
}

/// A choice menu that uses AppKit when the trigger has a native window.
pub fn native_dropdown_menu<E>(
    trigger: E,
    id: impl Into<ElementId>,
    handle: &ContextMenuHandle,
    align: MenuAlign,
    items: impl Fn(&mut App) -> Vec<MenuItem> + 'static,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    native_dropdown_menu_with_enabled(trigger, id, handle, align, true, Rc::new(items))
}

pub(crate) fn native_dropdown_menu_with_enabled<E>(
    trigger: E,
    id: impl Into<ElementId>,
    handle: &ContextMenuHandle,
    align: MenuAlign,
    enabled: bool,
    items: Rc<MenuItems>,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    dropdown_surface(trigger, id, handle, align, enabled, items, true)
}

fn dropdown_surface<E>(
    trigger: E,
    id: impl Into<ElementId>,
    handle: &ContextMenuHandle,
    align: MenuAlign,
    enabled: bool,
    items: Rc<MenuItems>,
    native: bool,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    let id: ElementId = id.into();
    anchored_surface(
        trigger,
        handle,
        align,
        SurfaceFocus::Card,
        enabled,
        native.then(|| items.clone()),
        move |handle| {
            MenuCard {
                id: id.clone(),
                handle: handle.clone(),
                items: items.clone(),
            }
            .into_any_element()
        },
    )
}

/// A dropdown-anchored panel holding arbitrary content.
///
/// Same trigger, anchoring and dismissal as [`dropdown_menu`], but the card
/// draws no chrome — the content owns its own surface — and it does not take
/// focus, so a search field inside can. Escape still works: the card declares
/// the menu key context, and key dispatch walks up to it from the focused
/// descendant.
pub fn popover<E>(
    trigger: E,
    handle: &ContextMenuHandle,
    align: MenuAlign,
    content: impl Fn(&ContextMenuHandle, &mut Window, &mut App) -> AnyElement + 'static,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    let content = Rc::new(content);
    anchored_surface(
        trigger,
        handle,
        align,
        SurfaceFocus::Content,
        true,
        None,
        move |handle| {
            PopoverCard {
                handle: handle.clone(),
                content: content.clone(),
            }
            .into_any_element()
        },
    )
}

/// Toggle a [`popover`] as if its trigger were clicked, for keyboard shortcuts.
///
/// Anchors to the trigger's last recorded bounds, so it no-ops until the
/// trigger has drawn at least once. The handle's toggle observers may update
/// the owning entity, so a caller holding that entity's lease must defer this.
pub fn toggle_popover(
    handle: &ContextMenuHandle,
    align: MenuAlign,
    window: &mut Window,
    cx: &mut App,
) {
    toggle_menu(handle, align, SurfaceFocus::Content, None, window, cx);
}

/// Toggle a dropdown from a shortcut, giving its entries keyboard focus.
pub fn toggle_dropdown(
    handle: &ContextMenuHandle,
    align: MenuAlign,
    window: &mut Window,
    cx: &mut App,
) {
    let items = handle.item_builder();
    toggle_menu(
        handle,
        align,
        SurfaceFocus::Card,
        items.as_deref(),
        window,
        cx,
    );
}

fn toggle_menu(
    handle: &ContextMenuHandle,
    align: MenuAlign,
    focus_target: SurfaceFocus,
    _native_items: Option<&MenuItems>,
    window: &mut Window,
    cx: &mut App,
) {
    if handle.is_open() {
        handle.close(window, cx);
        window.refresh();
        return;
    }
    let Some(anchor) = handle
        .trigger_bounds
        .get()
        .map(|bounds| align.anchor_point(bounds, px(TRIGGER_GAP)))
    else {
        return;
    };
    #[cfg(target_os = "macos")]
    if let Some(builder) = _native_items {
        let items = builder(cx);
        if items.is_empty()
            || super::native::show(
                &items,
                super::native::MenuPosition::Dropdown(anchor, align),
                window,
                cx,
            )
        {
            return;
        }
    }
    open_menu(handle, anchor, focus_target, true, window, cx);
}

/// The shared half of both dropdown surfaces: a trigger that records its bounds
/// and toggles the handle, plus the open card deferred and anchored to it.
fn anchored_surface<E>(
    trigger: E,
    handle: &ContextMenuHandle,
    align: MenuAlign,
    focus_target: SurfaceFocus,
    enabled: bool,
    native_items: Option<Rc<MenuItems>>,
    card: impl Fn(&ContextMenuHandle) -> AnyElement + 'static,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    let open_at = handle.state.borrow().open;
    let toggle_handle = handle.clone();
    let mut trigger = trigger
        .relative()
        .track_focus(&handle.trigger_focus)
        .tab_index(0)
        .child(trigger_probe(
            handle,
            native_items.as_ref().map(Rc::downgrade),
        ));

    if let Some(items) = native_items {
        // Let GPUI clear the pressed state before AppKit starts tracking.
        trigger.interactivity().on_click(move |_, window, cx| {
            if enabled {
                toggle_menu(
                    &toggle_handle,
                    align,
                    focus_target,
                    Some(items.as_ref()),
                    window,
                    cx,
                );
                cx.stop_propagation();
            }
        });
    } else {
        let key_handle = handle.clone();
        trigger = trigger
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if enabled {
                    toggle_menu(&toggle_handle, align, focus_target, None, window, cx);
                    cx.stop_propagation();
                }
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if enabled
                    && key_handle.trigger_focus.is_focused(window)
                    && !event.keystroke.modifiers.modified()
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                {
                    toggle_menu(&key_handle, align, focus_target, None, window, cx);
                    cx.stop_propagation();
                }
            });
    }

    let Some(position) = open_at else {
        return trigger.into_any_element();
    };
    let trigger_bounds = handle
        .trigger_bounds
        .get()
        .unwrap_or_else(|| Bounds::new(position, Size::default()));

    trigger
        .child(
            deferred(FloatingSurface::new(
                card(handle),
                trigger_bounds,
                align,
                px(TRIGGER_GAP),
                px(8.0),
            ))
            .with_priority(1),
        )
        .into_any_element()
}

/// Attach a context menu to `element`.
///
/// `items` is called only when the menu opens, so building the item list — which
/// may capture message content or run availability checks — never costs
/// anything on an ordinary frame.
pub fn context_menu<E>(
    element: E,
    id: impl Into<ElementId>,
    handle: &ContextMenuHandle,
    items: impl Fn(&mut App) -> Vec<MenuItem> + 'static,
) -> AnyElement
where
    E: ParentElement + Styled + InteractiveElement + IntoElement + 'static,
{
    let id: ElementId = id.into();
    let open_at = handle.state.borrow().open;
    let handle_for_down = handle.clone();
    let items: Rc<MenuItems> = Rc::new(items);

    let element = element
        .relative()
        .child(trigger_probe(handle, Some(Rc::downgrade(&items))))
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                if handle_for_down.show_context_menu(
                    event.position,
                    true,
                    items.as_ref(),
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                    window.prevent_default();
                }
            },
        );

    let Some(position) = open_at else {
        return element.into_any_element();
    };

    element
        .child(
            deferred(
                anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.0))
                    .child(MenuCard {
                        id,
                        handle: handle.clone(),
                        items: {
                            let handle = handle.clone();
                            Rc::new(move |_| handle.state.borrow().context_items.clone())
                        },
                    }),
            )
            .with_priority(1),
        )
        .into_any_element()
}
