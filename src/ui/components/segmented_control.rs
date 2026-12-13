use super::control::with_defaults;
use crate::platform::native_segments::NativeSegments;
use crate::ui::primitives::activation::with_activation;
use crate::ui::primitives::navigation::horizontal_navigation_target;
use crate::ui::squircle::SquircleExt;
use crate::ui::{ControlSize, StyledTypography, TextStyle, Theme};
use gpui::{
    App, Context, Div, ElementId, FocusHandle, KeyDownEvent, RenderOnce, SharedString, Stateful,
    StyleRefinement, Window, div, prelude::*, px,
};
use std::rc::Rc;

pub struct Segment<T> {
    id: ElementId,
    value: T,
    label: SharedString,
    symbol: Option<&'static str>,
    focus: FocusHandle,
}

impl<T> Segment<T> {
    pub fn new(
        id: impl Into<ElementId>,
        value: T,
        label: impl Into<SharedString>,
        focus: &FocusHandle,
    ) -> Self {
        Self {
            id: id.into(),
            value,
            label: label.into(),
            symbol: None,
            focus: focus.clone(),
        }
    }

    pub(crate) fn symbol(mut self, name: &'static str) -> Self {
        self.symbol = Some(name);
        self
    }
}

type ChangeHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct SegmentedControl<T: Clone + PartialEq + 'static> {
    base: Stateful<Div>,
    selected: T,
    options: Vec<Segment<T>>,
    size: ControlSize,
    pill: bool,
    native: bool,
    change: Option<ChangeHandler<T>>,
}

impl<T: Clone + PartialEq + 'static> SegmentedControl<T> {
    pub fn new(
        id: impl Into<ElementId>,
        selected: T,
        options: impl IntoIterator<Item = Segment<T>>,
    ) -> Self {
        Self {
            base: div().id(id),
            selected,
            options: options.into_iter().collect(),
            size: ControlSize::Small,
            pill: false,
            native: false,
            change: None,
        }
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub(crate) fn pill(mut self) -> Self {
        self.pill = true;
        self
    }

    pub(crate) fn native_tabs(mut self) -> Self {
        self.native = true;
        self.pill()
    }

    pub fn on_change<E: 'static>(
        mut self,
        cx: &mut Context<E>,
        handler: impl Fn(&mut E, T, &mut Window, &mut Context<E>) + 'static,
    ) -> Self {
        let listener = cx.listener(move |owner, value: &T, window, cx| {
            handler(owner, value.clone(), window, cx)
        });
        self.change = Some(Rc::new(move |value, window, cx| {
            listener(&value, window, cx)
        }));
        self
    }
}

impl<T: Clone + PartialEq + 'static> Styled for SegmentedControl<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl<T: Clone + PartialEq + 'static> RenderOnce for SegmentedControl<T> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Theme::current(cx);
        if self.native
            && let Some(index) = self
                .options
                .iter()
                .position(|option| option.value == self.selected)
            && let Some(id) = gpui::Element::id(&self.base)
        {
            let native =
                window.use_keyed_state(id, cx, |window, cx| NativeSegments::new(window, cx));
            if let Some(view) = native.read(cx) {
                let options = self.options;
                let count = options.len();
                let size = view.configure(
                    options
                        .iter()
                        .map(|option| (option.label.clone(), option.symbol)),
                    index,
                );
                let change = self.change.map(|change| {
                    Rc::new(move |next: usize, window: &mut Window, cx: &mut App| {
                        if let Some(option) = options.get(next) {
                            change(option.value.clone(), window, cx);
                        }
                    }) as ChangeHandler<usize>
                });
                return native_slot(
                    self.base,
                    &view.focus,
                    index,
                    count,
                    change.clone(),
                    colors.accent,
                )
                .w(size.width)
                .h(size.height)
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            if let Some(view) = native.read(cx) {
                                view.place(
                                    bounds,
                                    window.content_mask().bounds,
                                    size,
                                    index,
                                    change,
                                );
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element();
            }
        }
        let targets = Rc::new(
            self.options
                .iter()
                .map(|option| (option.value.clone(), option.focus.clone()))
                .collect::<Vec<_>>(),
        );
        let len = self.options.len();
        let pill = self.pill;
        let base = with_defaults(self.base, |base| {
            base.rounded(px(7.0))
                .border_1()
                .border_color(colors.border_strong)
                .flex()
                .overflow_hidden()
                .when(pill, |base| {
                    base.rounded_full()
                        .p(px(2.0))
                        .bg(colors.control_fill)
                        .border_color(colors.control_border)
                })
        })
        .tab_group();
        base.children(self.options.into_iter().enumerate().map(|(index, option)| {
            let selected = option.value == self.selected;
            let targets = targets.clone();
            let change = self.change.clone();
            let mut segment = div()
                .id(option.id)
                .track_focus(&option.focus)
                .tab_index(0)
                .tab_stop(true)
                .h(self.size.height())
                .px(px(if self.size == ControlSize::Mini {
                    9.0
                } else {
                    11.0
                }))
                .flex()
                .items_center()
                .cursor_default()
                .text_style(TextStyle::BODY)
                .text_color(if selected {
                    colors.text
                } else {
                    colors.text_secondary
                })
                .when(pill, |segment| segment.rounded_full())
                .when(!pill && index == 0, |segment| segment.rounded_l(px(6.0)))
                .when(!pill && index + 1 == len, |segment| {
                    segment.rounded_r(px(6.0))
                })
                .when(selected, |segment| {
                    segment.bg(if pill {
                        colors.overlay_strong
                    } else {
                        colors.overlay
                    })
                })
                .when(!selected, |segment| {
                    segment.hover(|style| style.text_color(colors.text))
                })
                .focus_visible(|style| {
                    style.shadow(vec![
                        gpui::BoxShadow::new(px(0.0), px(0.0), colors.accent)
                            .spread_radius(px(1.0))
                            .inset(),
                    ])
                })
                .child(option.label)
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let Some(next) =
                        horizontal_navigation_target(index, targets.len(), &event.keystroke.key)
                    else {
                        return;
                    };
                    if let Some(change) = &change {
                        window.focus(&targets[next].1, cx);
                        change(targets[next].0.clone(), window, cx);
                        cx.stop_propagation();
                    }
                });
            if let Some(change) = self.change.clone() {
                segment = with_activation(
                    segment,
                    Rc::new(move |window, cx| change(option.value.clone(), window, cx)),
                );
            }
            segment.squircle()
        }))
        .squircle()
        .into_any_element()
    }
}

// AppKit handles pointer tracking. GPUI keeps one tab stop across selection changes.
fn native_slot(
    base: Stateful<Div>,
    focus: &FocusHandle,
    index: usize,
    count: usize,
    change: Option<ChangeHandler<usize>>,
    accent: gpui::Hsla,
) -> Stateful<Div> {
    base.flex_none()
        .rounded_full()
        .track_focus(focus)
        .tab_index(0)
        .tab_stop(true)
        .focus_visible(|style| {
            style.shadow(vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), accent).spread_radius(px(2.0)),
            ])
        })
        .on_key_down(move |event, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let key = event.keystroke.key.as_str();
            let next = match key {
                "enter" | "space" => Some(index),
                _ => horizontal_navigation_target(index, count, key),
            };
            if let (Some(next), Some(change)) = (next, &change) {
                change(next, window, cx);
                cx.stop_propagation();
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn native_segment_keyboard_keeps_focus_across_changes(cx: &mut gpui::TestAppContext) {
        struct Picker {
            focus: FocusHandle,
            selected: usize,
            changes: Vec<usize>,
        }

        impl gpui::Render for Picker {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let change = cx.listener(|this, next: &usize, _, cx| {
                    this.selected = *next;
                    this.changes.push(*next);
                    cx.notify();
                });
                native_slot(
                    div().id("scheme"),
                    &self.focus,
                    self.selected,
                    3,
                    Some(Rc::new(move |next, window, cx| change(&next, window, cx))),
                    gpui::black(),
                )
            }
        }

        let (picker, cx) = cx.add_window_view(|_, cx| Picker {
            focus: cx.focus_handle(),
            selected: 0,
            changes: Vec::new(),
        });
        let focus = picker.read_with(cx, |picker, _| picker.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.simulate_keystrokes("right end left home cmd-right shift-end enter space");
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.changes, [1, 2, 1, 0, 0, 0])
        });
        cx.update(|window, _| assert!(focus.is_focused(window)));
    }
}
