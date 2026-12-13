use super::*;
use crate::ui::sidebar::{SIDEBAR_HORIZONTAL_PADDING, sidebar_focus_ring};
use crate::ui::{SearchField, SidebarItem};

impl SettingsPage {
    fn tile_colors(self) -> [u32; 2] {
        match self {
            Self::General => [0xbfc6cf, 0x747e8a],
            Self::Appearance => [0xff68a4, 0x9341ed],
            Self::Providers => [0xe364ff, 0x862aff],
            Self::Skills => [0xffb03a, 0xf45c07],
            Self::Usage => [0x33d7b6, 0x009683],
            Self::ComputerUse => [0x57bcff, 0x1862eb],
        }
    }
}

struct Row {
    page: SettingsPage,
    label_key: &'static str,
    label: SharedString,
    icon: &'static str,
    focus: FocusHandle,
    keywords: String,
}

impl Row {
    fn new(page: SettingsPage, label_key: &'static str, icon: &'static str, cx: &App) -> Self {
        Self {
            page,
            label_key: if page == SettingsPage::ComputerUse {
                "settings.computer_use_sidebar"
            } else {
                label_key
            },
            icon,
            label: SharedString::default(),
            keywords: String::new(),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    fn localize(&mut self) {
        use SettingsPage::*;
        self.label = tr!(self.label_key).into();
        let fields: &[&str] = match self.page {
            General => &[
                "settings.local_by_default",
                "settings.sidebar_gesture",
                "settings.sidebar_swipe",
                "settings.sidebar_option_swipe",
                "settings.render_math",
                "settings.daemon",
                "daemon.external_title",
                "daemon.credentials_title",
                "daemon.expose_title",
                "daemon.connection_title",
                "daemon.port",
                "daemon.allowed_origins",
                "daemon.websocket_url",
                "daemon.token",
            ],
            Appearance => &[
                "settings.theme",
                "settings.theme_light_mode",
                "settings.theme_dark_mode",
                "settings.color_scheme",
                "language.title",
                "settings.content_font_size",
                "settings.code_font_size",
            ],
            Providers => &["providers.coding_agents", "providers.binary_path"],
            Skills => &["skills.allowed_tools", "skills.detail_location"],
            Usage => &[
                "usage.daily",
                "usage.monthly",
                "usage.projects",
                "usage.cost",
                "usage.tokens",
            ],
            ComputerUse => &[
                "settings.computer_use",
                "computer_use.allow_apps",
                "computer_use.accessibility",
                "computer_use.screen_recording",
                "computer_use.always_allowed_apps",
            ],
        };
        self.keywords = self.label.to_lowercase();
        for field in fields {
            self.keywords.push(' ');
            self.keywords.push_str(&tr!(field).to_lowercase());
        }
        if self.page == Providers {
            for provider in ProviderKind::ALL {
                self.keywords.push(' ');
                self.keywords
                    .push_str(&provider.display_name().to_lowercase());
            }
        }
    }
}

fn matching_pages(rows: &[Row], query: &str) -> Vec<SettingsPage> {
    let query = query.to_lowercase();
    let import = format!(
        "{} {}",
        tr!("settings.import_theme"),
        tr!("settings.import_theme_formats")
    )
    .to_lowercase();
    rows.iter()
        .filter(|row| {
            query.split_whitespace().all(|word| {
                // Match action prefixes so a search for the daemon's “port”
                // doesn't also find “Import Theme”.
                row.keywords.contains(word)
                    || (row.page == SettingsPage::Appearance
                        && import.split_whitespace().any(|part| part.starts_with(word)))
            })
        })
        .map(|row| row.page)
        .collect()
}

pub(super) struct SettingsSidebar {
    search: Entity<TextInput>,
    rows: Vec<Row>,
    matches: Vec<SettingsPage>,
}

impl SettingsSidebar {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let search = cx.new(|cx| TextInput::new(window, cx).tab_stop().clear_on_escape());
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Edited => {
                    this.sidebar.filter(cx);
                    cx.notify();
                }
                InputEvent::Submit(_) => this.navigate_search("enter", window, cx),
                _ => {}
            },
        )
        .detach();
        let rows = visible_settings_pages()
            .map(|(page, label_key, icon)| Row::new(page, label_key, icon, cx))
            .collect();
        let mut sidebar = Self {
            search,
            rows,
            matches: Vec::new(),
        };
        sidebar.refresh_language(cx);
        sidebar
    }

    pub(super) fn refresh_language(&mut self, cx: &mut App) {
        self.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("settings.search"), cx)
        });
        for row in &mut self.rows {
            row.localize();
        }
        self.filter(cx);
    }

    fn filter(&mut self, cx: &App) {
        self.matches = matching_pages(&self.rows, self.search.read(cx).content());
    }

    pub(super) fn clear_search(&self, cx: &mut App) {
        self.search.update(cx, |input, cx| input.clear(cx));
    }

    pub(super) fn focus_page(&self, page: SettingsPage, window: &mut Window, cx: &mut App) {
        if let Some(row) = self.rows.iter().find(|row| row.page == page) {
            window.focus(&row.focus, cx);
        }
    }

    pub(super) fn focus_search(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.search.read(cx).focus(), cx);
        self.search
            .update(cx, |input, cx| input.select_all_text(cx));
    }
}

fn settings_search_field(search: Entity<TextInput>, window: &Window, cx: &App) -> SearchField {
    let theme = Theme::current(cx);
    let input = search.read(cx);
    let focus = input.focus();
    let focused = input.is_visually_focused(window);
    // Keep the magnifier centered at 26 pt and the text at 44 pt, like the rows.
    SearchField::new("settings-search", search)
        .icon_size(17.0)
        .w_full()
        .h(px(28.0))
        .rounded_full()
        .px(px(9.5))
        .gap(px(9.5))
        .border_0()
        .bg(theme.fill_strong)
        .when(focused, |field| {
            field.shadow(vec![sidebar_focus_ring(theme.accent)])
        })
        .cursor(gpui::CursorStyle::IBeam)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
            // Keep the focusable Settings root from taking focus on padding clicks.
            window.prevent_default();
        })
}

impl SettingsWindow {
    fn navigate_search(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.michelle.upgrade() else {
            return;
        };
        let current = model.read(cx).settings_ui.history.page;
        let pages = &self.sidebar.matches;
        let target = if key == "enter" {
            pages
                .iter()
                .find(|page| **page == current)
                .or_else(|| pages.first())
                .copied()
        } else {
            settings_navigation_target(pages, current, key)
        };
        if let Some(page) = target {
            self.select_page(page, key == "enter", window, cx);
        }
    }

    fn select_page(
        &self,
        page: SettingsPage,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self
            .michelle
            .update(cx, |model, cx| model.open_settings_page(page, cx));
        if focus {
            self.sidebar.focus_page(page, window, cx);
        }
    }

    pub(super) fn render_sidebar(
        &self,
        current: SettingsPage,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = Theme::current(cx);
        let field = settings_search_field(self.sidebar.search.clone(), window, cx);
        let mut navigation = div().flex().flex_col();
        let filtering = self.sidebar.matches.len() != self.sidebar.rows.len();
        for row in &self.sidebar.rows {
            let page = row.page;
            if !self.sidebar.matches.contains(&page) {
                continue;
            }
            let group_start = matches!(page, SettingsPage::Providers | SettingsPage::ComputerUse);
            navigation = navigation.child(
                SidebarItem::new(row.label_key, row.icon, row.label.clone())
                    .icon_tile(page.tile_colors())
                    .selected(page == current)
                    .when(!filtering && group_start, |row| row.mt(px(12.0)))
                    .track_focus(&row.focus)
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if !event.keystroke.modifiers.modified()
                            && let Some(next) = settings_navigation_target(
                                &this.sidebar.matches,
                                page,
                                &event.keystroke.key,
                            )
                        {
                            this.select_page(next, true, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_activation(cx, move |this, window, cx| {
                        this.select_page(page, true, window, cx)
                    }),
            );
        }
        if self.sidebar.matches.is_empty() {
            navigation = navigation.child(
                div()
                    .px(px(6.0))
                    .text_color(theme.text_secondary)
                    .child(tr!("find.no_results")),
            );
        }
        div()
            .w(px(SETTINGS_SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .tab_group()
            .child(settings_drag_region(
                div()
                    .id("settings-sidebar-titlebar")
                    .h(px(TOOLBAR_HEIGHT))
                    .flex_none(),
            ))
            .child(
                div()
                    .key_context("SettingsSearch")
                    .on_action(cx.listener(|this, _: &SelectNextEntry, window, cx| {
                        this.navigate_search("down", window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &SelectPreviousEntry, window, cx| {
                        this.navigate_search("up", window, cx)
                    }))
                    .px(px(SIDEBAR_HORIZONTAL_PADDING - 2.0))
                    .pt(px(15.0))
                    .pb(px(14.0))
                    .child(field),
            )
            .child(div().px(px(SIDEBAR_HORIZONTAL_PADDING)).child(navigation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SearchHarness {
        parent: FocusHandle,
        search: Entity<TextInput>,
    }

    impl Render for SearchHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.parent)
                .w(px(200.0))
                .child(settings_search_field(self.search.clone(), window, cx))
        }
    }

    #[gpui::test]
    fn clicks_anywhere_in_search_keep_focus_on_the_input(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| SearchHarness {
            parent: cx.focus_handle(),
            search: cx.new(|cx| TextInput::new(window, cx).tab_stop()),
        });
        let (parent, input) = view.read_with(cx, |view, cx| {
            (view.parent.clone(), view.search.read(cx).focus())
        });
        for (x, y) in [
            (1., 14.),
            (18., 14.),
            (80., 14.),
            (199., 14.),
            (100., 1.),
            (100., 27.),
        ] {
            cx.update(|window, cx| window.focus(&parent, cx));
            cx.simulate_click(gpui::point(px(x), px(y)), gpui::Modifiers::none());
            cx.update(|window, _| assert!(input.is_focused(window), "click at {x}, {y}"));
        }
    }

    #[gpui::test]
    fn search_matches_localized_labels_fields_and_providers(cx: &mut gpui::TestAppContext) {
        use SettingsPage::*;
        let rows = cx.update(|cx| {
            visible_settings_pages()
                .map(|(page, key, icon)| {
                    let mut row = Row::new(page, key, icon, cx);
                    row.localize();
                    row
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(matching_pages(&rows, "  ").len(), rows.len());
        assert_eq!(matching_pages(&rows, &tr!("settings.skills")), [Skills]);
        assert_eq!(
            matching_pages(&rows, &tr!("settings.import_theme")),
            [Appearance]
        );
        assert_eq!(matching_pages(&rows, "Ghostty"), [Appearance]);
        let query = format!(
            "{}  {}",
            tr!("settings.code_font_size"),
            tr!("settings.theme")
        );
        let pages = matching_pages(&rows, &query.to_uppercase());
        assert_eq!(pages, [Appearance]);
        assert_eq!(
            settings_navigation_target(&pages, General, "down"),
            Some(Appearance)
        );
        assert_eq!(matching_pages(&rows, " cOdEx "), [Providers]);
        assert_eq!(
            matching_pages(&rows, &tr!("settings.sidebar_option_swipe")),
            [General]
        );
        assert_eq!(matching_pages(&rows, &tr!("settings.daemon")), [General]);
        assert_eq!(matching_pages(&rows, &tr!("daemon.port")), [General]);
        assert!(matching_pages(&rows, "no-such-setting").is_empty());
    }

    #[test]
    fn settings_symbols_are_preloaded() {
        for (_, _, name) in SETTINGS_PAGES {
            assert!(
                crate::ui::icons::sf_symbols::SYMBOLS.contains(&name),
                "{name}"
            );
        }
    }
}
