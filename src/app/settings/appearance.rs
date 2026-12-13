use super::*;
use crate::ui::h_stack;
use crate::ui::primitives::navigation::horizontal_navigation_target;
use crate::ui::squircle::SquircleExt;

mod delete;

fn theme_choices(
    themes: &[ThemeDefinition],
    dark: bool,
) -> impl Iterator<Item = &ThemeDefinition> + Clone {
    // The catalog keeps System first for fallback. Only the picker puts Custom first.
    let (builtins, custom) = themes.split_at(themes.partition_point(|theme| !theme.is_custom()));
    custom
        .iter()
        .chain(builtins)
        .filter(move |theme| theme.supports(dark))
}

impl Michelle {
    pub(super) fn reveal_theme_choices(&self) {
        for dark in [false, true] {
            let selected =
                ThemeDefinition::selected(&self.settings.themes, &self.state.app_settings, dark);
            self.reveal_theme(dark, &selected.file);
        }
    }

    pub(super) fn reveal_theme(&self, dark: bool, file: &Option<String>) {
        if let Some(index) =
            theme_choices(&self.settings.themes, dark).position(|theme| theme.file == *file)
        {
            self.settings_ui.theme_scroll[usize::from(dark)].scroll_to_item(index);
        }
    }

    fn choose_theme(
        &mut self,
        dark: bool,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = theme_choices(&self.settings.themes, dark)
            .nth(index)
            .map(|theme| theme.file.clone())
        else {
            return;
        };
        self.settings_ui.theme_scroll[usize::from(dark)].scroll_to_item(index);
        let focus = self.transcript_control_focus(format!("theme-{dark}-{index}"), cx);
        window.focus(&focus, cx);
        self.set_theme(dark, file, window, cx);
    }

    pub(super) fn theme_strip(&self, dark: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let (id, title) = if dark {
            ("dark-themes", tr!("settings.theme_dark_mode"))
        } else {
            ("light-themes", tr!("settings.theme_light_mode"))
        };
        let selected =
            ThemeDefinition::selected(&self.settings.themes, &self.state.app_settings, dark);
        let choices = theme_choices(&self.settings.themes, dark);
        let count = choices.clone().count();
        let custom_count = choices
            .clone()
            .take_while(|theme| theme.is_custom())
            .count();
        let scroll = &self.settings_ui.theme_scroll[usize::from(dark)];
        let shadow = theme
            .shadow
            .opacity(if theme.is_dark { 0.14 } else { 0.06 });
        let cards = choices.enumerate().map(|(index, definition)| {
            let group = if index == custom_count {
                Some((tr!("settings.theme_builtin"), count - 1))
            } else if index == 0 {
                Some((tr!("settings.theme_custom"), custom_count - 1))
            } else {
                None
            };
            let current = definition.file == selected.file;
            let focus = self.transcript_control_focus(format!("theme-{dark}-{index}"), cx);
            let card = v_stack()
                .id((id, index))
                .track_focus(&focus)
                .tab_index(0)
                .tab_stop(current)
                .w(px(120.0))
                .flex_none()
                .items_center()
                .focus_visible(|style| style.underline())
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if !event.keystroke.modifiers.modified()
                        && let Some(next) =
                            horizontal_navigation_target(index, count, &event.keystroke.key)
                    {
                        this.choose_theme(dark, next, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_activation(cx, move |this, window, cx| {
                    this.choose_theme(dark, index, window, cx)
                })
                .child(
                    div()
                        .rounded(px(18.0))
                        .border_2()
                        .border_color(if current {
                            theme.accent
                        } else {
                            gpui::transparent_black()
                        })
                        .p(px(2.0))
                        .child(theme_preview(definition.colors(dark)))
                        .squircle(),
                )
                .child(
                    h_stack()
                        .h(px(20.0))
                        .max_w_full()
                        .px(px(4.0))
                        .text_color(theme.text_secondary)
                        .text_style(if current {
                            TextStyle::SUBHEADLINE.bold()
                        } else {
                            TextStyle::SUBHEADLINE
                        })
                        .child(div().min_w_0().truncate().child(definition.name.clone())),
                );
            let card = if definition.is_custom() {
                self.custom_theme_menu(card, definition, dark, index, cx)
            } else {
                card.into_any_element()
            };
            // Scroll the end insets with the cards, including keyboard reveals.
            v_stack()
                .flex_none()
                .when(index == 0, |column| column.pl(px(6.0)))
                .when(index + 1 == count, |column| column.pr(px(6.0)))
                .child(div().h(px(22.0)).when_some(group, |row, (title, last)| {
                    row.child(theme_group_header(
                        title,
                        last,
                        scroll.clone(),
                        theme.text_tertiary,
                    ))
                }))
                .child(card)
        });
        v_stack()
            .gap(px(8.0))
            .child(
                h_stack()
                    .pl(px(10.0))
                    .gap(px(5.0))
                    .child(Label::new(title).text_style(TextStyle::BODY.bold()))
                    .when(theme.is_dark == dark, |heading| {
                        heading.child(
                            Label::new(format!("— {}", tr!("settings.theme_active")))
                                .text_color(theme.text_tertiary),
                        )
                    }),
            )
            .child(
                Surface::new()
                    .relative()
                    .py(px(10.0))
                    .child(
                        div()
                            .id(id)
                            .tab_group()
                            .w_full()
                            .flex()
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(scroll)
                            .children(cards),
                    )
                    .child(scrollbar::horizontal_edge_fades(
                        scroll.clone(),
                        shadow,
                        px(8.0),
                        px(Surface::RADIUS),
                    )),
            )
    }
}

fn group_title_x(start: Pixels, end: Pixels, viewport_left: Pixels, width: Pixels) -> Pixels {
    (start + px(8.0))
        .max(viewport_left + px(14.0))
        .min(end - width - px(8.0))
}

fn theme_group_header(
    title: String,
    last: usize,
    scroll: ScrollHandle,
    color: Hsla,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            // The scroll handle has applied keyboard reveals and clamped this frame's offset.
            let end = scroll.bounds_for_item(last)?.right() + scroll.offset().x;
            let viewport = scroll.bounds();
            if end <= viewport.left() || bounds.left() >= viewport.right() {
                return None;
            }
            let mut label = div()
                .debug_selector(|| title.clone())
                .text_style(TextStyle::SUBHEADLINE)
                .text_color(color)
                .whitespace_nowrap()
                .child(title)
                .into_any_element();
            let space = gpui::AvailableSpace::MaxContent;
            let measured = label.layout_as_root(size(space, space), window, cx);
            let x = group_title_x(bounds.left(), end, viewport.left(), measured.width);
            label.prepaint_at(point(x, bounds.top()), window, cx);
            Some(label)
        },
        |_, label, window, cx| {
            if let Some(mut label) = label {
                label.paint(window, cx);
            }
        },
    )
    .size_full()
}

fn theme_preview(colors: Theme) -> impl IntoElement {
    v_stack()
        .w(px(112.0))
        .h(px(68.0))
        .rounded(px(14.0))
        .border_1()
        .border_color(colors.border)
        .bg(colors.background)
        .justify_between()
        .p(px(6.0))
        .child(
            h_stack()
                .flex_1()
                .px(px(5.0))
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(19.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors.text)
                        .child("Aa"),
                )
                .child(
                    div()
                        .rounded(px(5.0))
                        .bg(colors.selection.background)
                        .text_color(colors.selection.foreground)
                        .font_family(crate::md::render::MONO_FAMILY)
                        .text_size(px(13.0))
                        .line_height(px(22.0))
                        .px(px(4.0))
                        .child("~/"),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .items_end()
                        .pb(px(3.0))
                        .rounded(px(4.0))
                        .w(px(12.0))
                        .h(px(22.0))
                        .bg(colors.accent)
                        .child(
                            div()
                                .w(px(7.0))
                                .h(px(1.0))
                                .bg(colors.terminal_palette.cursor_text),
                        ),
                ),
        )
        .child(h_stack().justify_center().children((0..8).map(|slot| {
            div()
                .flex_none()
                .size(px(16.0))
                .rounded_full()
                .when(slot > 0, |dot| dot.ml(px(-4.0)))
                .border_1()
                .border_color(colors.background)
                .bg(colors.palette_color(slot))
        })))
        .squircle()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_themes_precede_system_in_both_pickers() {
        let mut themes = ThemeDefinition::bundled();
        assert_eq!(theme_choices(&themes, false).next().unwrap().name, "System");
        for name in ["Zinc", "Amber"] {
            let mut custom = ThemeDefinition::default();
            custom.name = name.into();
            custom.file = Some(format!("{name}.toml"));
            ThemeDefinition::insert_custom(&mut themes, custom);
        }
        for dark in [false, true] {
            let names = theme_choices(&themes, dark)
                .take(3)
                .map(|theme| theme.name.as_str())
                .collect::<Vec<_>>();
            assert_eq!(names, ["Amber", "Zinc", "System"]);
        }
    }

    #[gpui::test]
    fn headings_stick_then_yield_to_the_next_group(cx: &mut gpui::TestAppContext) {
        struct Strip(ScrollHandle);

        impl Render for Strip {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("strip")
                    .w(px(240.0))
                    .flex()
                    .overflow_x_scroll()
                    .track_scroll(&self.0)
                    .children((0..6).map(|index| {
                        div().w(px(120.0)).h(px(22.0)).flex_none().when(
                            index == 0 || index == 3,
                            |column| {
                                let (title, last) = if index == 0 {
                                    ("Custom", 2)
                                } else {
                                    ("Built-in", 5)
                                };
                                column.child(theme_group_header(
                                    title.into(),
                                    last,
                                    self.0.clone(),
                                    gpui::black(),
                                ))
                            },
                        )
                    }))
            }
        }

        let scroll = ScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| Strip(scroll.clone()));
        let left = scroll.bounds().left();
        assert_eq!(cx.debug_bounds("Custom").unwrap().left(), left + px(14.0));
        cx.update(|window, _| {
            scroll.set_offset(point(px(-200.0), px(0.0)));
            window.refresh();
        });
        assert_eq!(cx.debug_bounds("Custom").unwrap().left(), left + px(14.0));
        cx.update(|window, _| {
            scroll.set_offset(point(px(-330.0), px(0.0)));
            window.refresh();
        });
        let previous = cx.debug_bounds("Custom").unwrap();
        let next = cx.debug_bounds("Built-in").unwrap();
        assert_eq!(previous.right() + px(16.0), next.left());
        cx.update(|window, _| {
            scroll.scroll_to_item(5);
            window.refresh();
        });
        assert!(cx.debug_bounds("Custom").is_none());
        assert_eq!(cx.debug_bounds("Built-in").unwrap().left(), left + px(14.0));
    }
}
