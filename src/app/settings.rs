use gpui::{
    AnyWindowHandle, ElementId, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, point, size,
};

use super::*;
use crate::ui::primitives::navigation::next_picker_highlight;
use crate::ui::sidebar::{
    SIDEBAR_HORIZONTAL_PADDING, SIDEBAR_ITEM_GAP, SIDEBAR_TOP_PADDING, SidebarDisclosure,
};
use crate::ui::{
    ActivationExt, Badge, Button, Divider, FormRow, IconButton, InfoRow, Label, Picker, Section,
    StatusTone, Surface, Toggle, v_stack,
};

pub(super) mod model;
pub(super) mod permissions;
pub(super) mod plan_usage;
pub(super) mod providers;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SettingsPage {
    General,
    Providers,
    Skills,
    Usage,
    Daemon,
    ComputerUse,
    Appearance,
}

impl SettingsPage {
    /// Keep the Settings sidebar and command palette visibility in sync.
    pub(super) fn is_visible_in_navigation(self) -> bool {
        self != Self::ComputerUse || crate::computer_use::is_available()
    }
}

/// Focus, form fields and navigation for the Settings interface.
pub(super) struct SettingsUi {
    pub(super) page: SettingsPage,
    pub(super) opening: bool,
    pub(super) menus: RefCell<HashMap<SharedString, ContextMenuHandle>>,
    pub(in crate::app) daemon_port_input: Entity<TextInput>,
    pub(in crate::app) daemon_origins_input: Entity<TextInput>,
    pub(in crate::app) daemon_token_revealed: bool,
    pub(in crate::app) focus: FocusHandle,
    pub(in crate::app) sidebar_focuses: RefCell<HashMap<SharedString, FocusHandle>>,
    pub(in crate::app) expanded_provider: Option<ProviderKind>,
    pub(in crate::app) provider_path_input: Entity<TextInput>,
    pub(in crate::app) scroll: ScrollHandle,
    pub(in crate::app) scrollbar: Rc<ScrollbarState>,
}

use crate::ui::SidebarItem;

struct SettingsWindow {
    michelle: WeakEntity<Michelle>,
    workspace: AnyWindowHandle,
}

impl SettingsWindow {
    fn new(
        michelle: &Entity<Michelle>,
        workspace: AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(michelle, |_, michelle, cx| {
            if !michelle.read(cx).panels_sliding() {
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                let _ = this
                    .michelle
                    .update(cx, |michelle, cx| match michelle.settings_ui.page {
                        SettingsPage::ComputerUse => {
                            michelle.request_computer_permissions(false, cx)
                        }
                        SettingsPage::Skills => michelle.ensure_skills_catalog(true, cx),
                        _ => {}
                    });
            }
        })
        .detach();
        cx.on_focus_lost(window, |this, window, cx| {
            if let Some(michelle) = this.michelle.upgrade() {
                let focus = michelle.read(cx).settings_ui.focus.clone();
                window.focus(&focus, cx);
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            let _ = this.michelle.update(cx, |michelle, cx| {
                michelle.settings_ui.menus.borrow_mut().clear();
                michelle.settings_ui.daemon_token_revealed = false;
                michelle.set_toast_hovered(false, cx);
                let expected = michelle
                    .selected_theme()
                    .resolve(michelle.state.app_settings.theme, cx.window_appearance());
                // Closing Settings can cancel the animated theme change before it commits.
                if Theme::current(cx) != expected {
                    let _ = this.workspace.update(cx, |_, window, cx| {
                        michelle.apply_theme(false, window, cx);
                    });
                }
            });
        })
        .detach();
        Self {
            michelle: michelle.downgrade(),
            workspace,
        }
    }

    fn dispatch_to_workspace(&self, action: impl gpui::Action, cx: &mut App) {
        let _ = self.workspace.update(cx, |_, window, cx| {
            window.activate_window();
            window.dispatch_action(Box::new(action), cx);
        });
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self
            .michelle
            .upgrade()
            .map(|michelle| michelle.update(cx, |michelle, cx| michelle.render_settings(cx)));
        div()
            .key_context("MichelleSettings")
            .relative()
            .size_full()
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_action(cx.listener(|this, _: &NewSession, _, cx| {
                this.dispatch_to_workspace(NewSession, cx);
            }))
            .on_action(cx.listener(|this, _: &NewProject, _, cx| {
                this.dispatch_to_workspace(NewProject, cx);
            }))
            .children(content)
    }
}

const SETTINGS_SIDEBAR_WIDTH: f32 = 216.0;
const SETTINGS_MIN_WIDTH: f32 = 720.0;
const SETTINGS_MAX_WIDTH: f32 = 900.0;
const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

/// The Usage page is a dashboard, not a form; it mirrors T3 Code's wide
/// two-column layout and needs the extra room for the chart.
const SETTINGS_USAGE_MAX_WIDTH: f32 = 1024.0;

const SETTINGS_PAGES: [(SettingsPage, &str, &str, u32); 7] = [
    (
        SettingsPage::General,
        "settings.general",
        "gearshape",
        0x626B79,
    ),
    (
        SettingsPage::Appearance,
        "settings.appearance",
        "circle.lefthalf.filled",
        0x814DCC,
    ),
    (
        SettingsPage::Providers,
        "settings.providers",
        "cpu",
        0x166BCA,
    ),
    (
        SettingsPage::Skills,
        "settings.skills",
        "shippingbox",
        0xB45413,
    ),
    (SettingsPage::Usage, "settings.usage", "chart.bar", 0x217B4B),
    (
        SettingsPage::Daemon,
        "settings.daemon",
        "server.rack",
        0xBC3D61,
    ),
    (
        SettingsPage::ComputerUse,
        "settings.computer_use_sidebar",
        "cursorarrow.rays",
        0x157578,
    ),
];

fn visible_settings_pages() -> impl Iterator<Item = (SettingsPage, &'static str, &'static str, u32)>
{
    SETTINGS_PAGES
        .into_iter()
        .filter(|(page, ..)| page.is_visible_in_navigation())
}

fn settings_navigation_target(
    pages: &[SettingsPage],
    current: SettingsPage,
    key: &str,
) -> Option<SettingsPage> {
    match key {
        "home" => pages.first().copied(),
        "end" => pages.last().copied(),
        _ => {
            let current = pages.iter().position(|page| *page == current);
            next_picker_highlight(current, pages.len(), key).map(|index| pages[index])
        }
    }
}

fn settings_drag_region(region: Stateful<Div>) -> Stateful<Div> {
    region.on_mouse_down(MouseButton::Left, |event, window, _| {
        if event.click_count == 2 {
            window.titlebar_double_click();
        } else {
            crate::platform::start_window_move(window);
        }
    })
}

impl Michelle {
    pub(crate) fn open_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.show_settings(None, window, cx);
    }

    pub(super) fn show_settings(
        &mut self,
        page: Option<SettingsPage>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = cx
            .windows()
            .iter()
            .find_map(|w| w.downcast::<SettingsWindow>())
        {
            if let Some(page) = page {
                self.open_settings_page(page, cx);
            }
            let _ = settings.update(cx, |_, window, _| window.activate_window());
            return;
        }

        if self.settings_ui.opening {
            if let Some(page) = page {
                self.open_settings_page(page, cx);
            }
            return;
        }
        self.settings_ui.opening = true;
        self.open_settings_page(page.unwrap_or(SettingsPage::General), cx);
        // Warm the scan while General is still visible.
        self.ensure_usage_history(false, cx);
        let display_id = window.display(cx).map(|display| display.id());
        let workspace = window.window_handle();
        let michelle = cx.entity();
        let bounds =
            WindowBounds::centered(display_id, size(px(SETTINGS_MAX_WIDTH), px(720.0)), cx);
        let opening = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(tr!("settings.title").into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(19.0), px(19.0))),
                }),
                app_owns_titlebar_drag: true,
                window_background: WindowBackgroundAppearance::Blurred,
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(SETTINGS_MIN_WIDTH), px(520.0))),
                display_id,
                ..Default::default()
            },
            move |window, cx| {
                let focus = michelle.read(cx).settings_ui.focus.clone();
                window.focus(&focus, cx);
                let theme = Theme::current(cx);
                crate::platform::set_window_appearance(window, Some(theme.is_dark));
                crate::platform::limit_window_width(window, f64::from(SETTINGS_MAX_WIDTH));
                crate::platform::configure_sidebar_material(window, theme.is_dark, theme.sidebar);
                crate::platform::set_sidebar_material_width(window, SETTINGS_SIDEBAR_WIDTH);
                crate::platform::configure_touch_scrolling(window, cx);
                cx.new(|cx| SettingsWindow::new(&michelle, workspace, window, cx))
            },
        );
        cx.spawn(async move |this, cx| {
            if let Err(error) = opening.await {
                eprintln!("Failed to open settings: {error:#}");
            }
            let _ = this.update(cx, |this, _| this.settings_ui.opening = false);
        })
        .detach();
    }

    pub(super) fn settings_menu_handle(
        &self,
        id: impl Into<SharedString>,
        cx: &mut App,
    ) -> ContextMenuHandle {
        self.settings_ui
            .menus
            .borrow_mut()
            .entry(id.into())
            .or_insert_with(|| ContextMenuHandle::new(cx))
            .clone()
    }

    /// Switch the settings view to `page`, warming the Usage scan when that
    /// is where the user is heading.
    fn open_settings_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        // Secrets are revealed only for the current visit to the page. This
        // also masks the token again when the Daemon row is reselected.
        self.settings_ui.daemon_token_revealed = false;
        self.settings_ui.page = page;
        // Each page starts at its own top; a scroll position carried over
        // from the previous page would land mid-content.
        self.settings_ui.scroll.set_offset(gpui::Point::default());
        if page == SettingsPage::Usage {
            self.ensure_usage_history(false, cx);
        }
        if page == SettingsPage::Skills {
            self.ensure_skills_catalog(false, cx);
        }
        cx.notify();
    }

    fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let sidebar = self.render_settings_sidebar(cx);
        let content = self.render_settings_content(cx);
        let toast = self.render_active_toast(cx);
        div()
            .track_focus(&self.settings_ui.focus)
            .relative()
            .size_full()
            .flex()
            .text_color(theme.text)
            .font_family(".SystemUIFont")
            .text_style(TextStyle::BODY)
            .child(sidebar)
            .child(content)
            .children(toast)
            .into_any_element()
    }

    fn render_settings_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let current_page = self.settings_ui.page;
        let mut navigation = div().flex().flex_col().gap(px(SIDEBAR_ITEM_GAP));
        let focus_for = |id: SharedString, cx: &mut App| {
            self.settings_ui
                .sidebar_focuses
                .borrow_mut()
                .entry(id)
                .or_insert_with(|| cx.focus_handle())
                .clone()
        };
        for (page, label_key, icon_path, icon_color) in visible_settings_pages() {
            let selected = current_page == page;
            let id = SharedString::from(format!("settings-tab-{page:?}"));
            let focus = focus_for(id.clone(), cx);
            navigation = navigation.child(
                SidebarItem::new(id, icon_path, crate::i18n::translate(label_key))
                    .selected(selected)
                    .icon_tile(rgb(icon_color).into())
                    .disclosure(SidebarDisclosure::Reserved)
                    .track_focus(&focus)
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.modifiers.modified() {
                            return;
                        }
                        let pages = visible_settings_pages()
                            .map(|(page, ..)| page)
                            .collect::<Vec<_>>();
                        let Some(next) =
                            settings_navigation_target(&pages, page, &event.keystroke.key)
                        else {
                            return;
                        };
                        this.open_settings_page(next, cx);
                        let id = SharedString::from(format!("settings-tab-{next:?}"));
                        let focus = this.settings_ui.sidebar_focuses.borrow().get(&id).cloned();
                        if let Some(focus) = focus {
                            window.focus(&focus, cx);
                        }
                        cx.stop_propagation();
                    }))
                    .on_activation(cx, move |this, _, cx| {
                        this.open_settings_page(page, cx);
                    }),
            );
        }

        div()
            .w(px(SETTINGS_SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(settings_drag_region(
                div()
                    .id("settings-sidebar-titlebar")
                    .h(px(TOOLBAR_HEIGHT))
                    .flex_none(),
            ))
            .child(
                div()
                    .px(px(SIDEBAR_HORIZONTAL_PADDING))
                    .pt(px(SIDEBAR_TOP_PADDING))
                    .tab_group()
                    .child(navigation),
            )
    }

    fn render_settings_content(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let page = self.settings_ui.page;
        let content = div()
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .flex_col()
            .border_l(px(0.5))
            .border_color(theme.sidebar_border)
            .bg(if page == SettingsPage::Usage {
                theme.canvas
            } else {
                theme.surface
            });
        // Skills fills the content column with its own split view.
        if page == SettingsPage::Skills {
            return content.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_skills_settings(cx)),
            );
        }
        // The Monthly and Projects list views own their own scrolling, so
        // their pages fill the viewport instead of riding the shared scroll
        // container.
        let fills_viewport = page == SettingsPage::Usage
            && matches!(
                self.usage_ui.view,
                UsageViewMode::Monthly | UsageViewMode::Projects
            );
        // The titlebar strip is transparent; once content slides under it, a
        // hairline marks the boundary so the clip edge reads as a header
        // rather than a glitch.
        let content_scrolled = !fills_viewport && self.settings_ui.scroll.offset().y < px(-1.0);
        let max_width = px(match page {
            SettingsPage::Usage => SETTINGS_USAGE_MAX_WIDTH,
            _ => SETTINGS_CONTENT_MAX_WIDTH,
        });
        let title = match page {
            SettingsPage::General => tr!("settings.general"),
            SettingsPage::Providers => tr!("settings.providers"),
            SettingsPage::Skills => unreachable!("skills has its own split view"),
            SettingsPage::Usage => tr!("settings.usage"),
            SettingsPage::Daemon => tr!("settings.daemon"),
            SettingsPage::ComputerUse => tr!("settings.computer_use"),
            SettingsPage::Appearance => tr!("settings.appearance"),
        };
        let title = div()
            .left(px(-2.0))
            .truncate()
            .text_style(TextStyle::TITLE_3.bold())
            .child(title);
        let titlebar = if page == SettingsPage::Usage {
            let (views, actions) = self.render_usage_toolbar(cx);
            div()
                .h(px(TOOLBAR_HEIGHT))
                .flex_none()
                .px(px(20.0))
                .child(
                    div()
                        .w_full()
                        .max_w(max_width)
                        .mx_auto()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(settings_drag_region(
                            div()
                                .id("settings-usage-titlebar")
                                .h_full()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .child(title),
                        ))
                        .child(views)
                        .child(div().flex_1().flex().justify_end().child(actions)),
                )
                .into_any_element()
        } else {
            settings_drag_region(
                div()
                    .id("settings-content-titlebar")
                    .h(px(TOOLBAR_HEIGHT))
                    .flex()
                    .items_center()
                    .px(px(32.0))
                    .child(title.w_full().max_w(max_width).mx_auto()),
            )
            .into_any_element()
        };
        let content = content.child(div().relative().flex_none().child(titlebar).when(
            content_scrolled,
            |element| {
                element.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(1.0))
                        .bg(theme.border),
                )
            },
        ));

        let inner = div()
            .w_full()
            .max_w(max_width)
            .mx_auto()
            .when(fills_viewport, |element| {
                element.h_full().min_h_0().flex().flex_col()
            })
            .child(match page {
                SettingsPage::General => self.render_general_settings(cx),
                SettingsPage::Providers => self.render_providers_settings(cx),
                SettingsPage::Skills => unreachable!("skills has its own split view"),
                SettingsPage::Usage => self.render_usage_settings(cx),
                SettingsPage::Daemon => self.render_daemon_settings(cx),
                SettingsPage::ComputerUse => self.render_computer_use_settings(cx),
                SettingsPage::Appearance => self.render_appearance_settings(cx),
            });

        content.child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(
                    div()
                        .id("settings-content-scroll")
                        .size_full()
                        .when(!fills_viewport, |element| {
                            element
                                .overflow_y_scroll()
                                .track_scroll(&self.settings_ui.scroll)
                                .pb(px(48.0))
                        })
                        .when(fills_viewport, |element| {
                            element.min_h_0().flex().flex_col()
                        })
                        .px(px(20.0))
                        .child(inner),
                )
                .when(!fills_viewport, |element| {
                    element.child(scrollbar::vertical(
                        &self.settings_ui.scroll,
                        &self.settings_ui.scrollbar,
                    ))
                }),
        )
    }

    pub(super) fn settings_toggle(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
    ) -> Toggle {
        Toggle::new(id, on).accessibility_label(label)
    }

    fn render_general_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        v_stack()
            .child(
                Surface::new().mt(px(4.0)).px(px(10.0)).py(px(10.0)).child(
                    Section::new(tr!("settings.local_by_default"))
                        .description(tr!("settings.local_by_default_description")),
                ),
            )
            .child(
                Surface::new().mt(px(10.0)).child(
                    FormRow::new(tr!("settings.render_math"))
                        .description(tr!("settings.render_math_description"))
                        .control(
                            Self::settings_toggle(
                                "render-math-toggle",
                                tr!("settings.render_math"),
                                self.state.app_settings.render_math,
                            )
                            .on_change(cx, |this, enabled, _, cx| {
                                this.set_render_math(enabled, cx)
                            }),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_daemon_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        if self.daemon.is_remote() {
            return Surface::new()
                .mt(px(4.0))
                .px(px(10.0))
                // .py(px(10.0))
                .child(
                    Section::new(tr!("daemon.external_title"))
                        .description(tr!("daemon.external_description")),
                )
                .into_any_element();
        }
        let enabled = self.state.app_settings.daemon_exposure.enabled;
        let pending = self.settings.daemon_reconfigure_pending;
        let fields_dirty = self.daemon_exposure_fields_dirty(cx);
        let port = self.state.app_settings.daemon_exposure.port;
        let websocket_url = format!("ws://{}:{port}", self.settings.daemon_hostname);
        let token = self.state.app_settings.daemon_exposure.token.clone();
        let token_revealed = self.settings_ui.daemon_token_revealed;
        let apply_button = Button::form(
            "apply-daemon-settings",
            if pending {
                tr!("daemon.restarting")
            } else {
                tr!("daemon.apply")
            },
            cx,
        )
        .disabled(pending || !fields_dirty)
        .on_activation(cx, |this, _, cx| this.apply_daemon_exposure_fields(cx));
        let url_copied = self.control_was_copied("daemon-url");
        let copy_url = websocket_url.clone();
        let copy_url_button = Button::form(
            "copy-daemon-url",
            if url_copied {
                tr!("common.copied")
            } else {
                tr!("common.copy")
            },
            cx,
        )
        .icon(icon(
            if url_copied {
                "checkmark"
            } else {
                "doc.on.doc"
            },
            11.0,
            theme.text,
        ))
        .on_activation(cx, move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
            this.show_control_copied("daemon-url", cx);
        });
        let token_copied = self.control_was_copied("daemon-token");
        let copy_token = token.clone();
        let copy_token_button = Button::form(
            "copy-daemon-token",
            if token_copied {
                tr!("common.copied")
            } else {
                tr!("common.copy")
            },
            cx,
        )
        .icon(icon(
            if token_copied {
                "checkmark"
            } else {
                "doc.on.doc"
            },
            11.0,
            theme.text,
        ))
        .on_activation(cx, move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_token.clone()));
            this.show_control_copied("daemon-token", cx);
        });
        let reveal_token_button = Button::form("reveal-daemon-token", "", cx)
            .w(px(24.0))
            .px(px(0.0))
            .icon(icon(
                if token_revealed { "eye.slash" } else { "eye" },
                12.0,
                theme.text,
            ))
            .tooltip(if token_revealed {
                tr!("daemon.hide_token")
            } else {
                tr!("daemon.reveal_token")
            })
            .on_activation(cx, |this, _, cx| {
                this.settings_ui.daemon_token_revealed = !this.settings_ui.daemon_token_revealed;
                cx.notify();
            });
        let regenerate_button = Button::form(
            "regenerate-daemon-token",
            tr!("daemon.regenerate_token"),
            cx,
        )
        .disabled(pending)
        .on_activation(cx, |this, _, cx| this.regenerate_daemon_token(cx));
        let mono_value = |value: String| {
            div()
                .min_w_0()
                .truncate()
                .font_family(".SystemUIFontMonospaced")
                .text_size(px(12.5))
                .text_color(theme.text)
                .child(SharedString::from(value))
        };
        v_stack()
            .mt(px(4.0))
            .w_full()
            .gap(px(12.0))
            .child(
                Surface::new().child(
                    FormRow::new(tr!("daemon.expose_title"))
                        .label_content(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    Label::new(tr!("daemon.expose_title"))
                                        .text_style(TextStyle::BODY),
                                )
                                .child(
                                    Badge::new(if pending {
                                        tr!("daemon.status_restarting")
                                    } else if enabled {
                                        tr!("daemon.status_exposed")
                                    } else {
                                        tr!("daemon.status_local")
                                    })
                                    .tone(if enabled {
                                        StatusTone::Success
                                    } else {
                                        StatusTone::Neutral
                                    })
                                    .text_style(TextStyle::SUBHEADLINE)
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .when(!enabled, |badge| {
                                        badge.text_color(theme.text.opacity(0.8))
                                    }),
                                ),
                        )
                        .description(tr!("daemon.expose_description"))
                        .control(
                            Self::settings_toggle(
                                "daemon-exposure-toggle",
                                tr!("daemon.expose_title"),
                                enabled,
                            )
                            .disabled(pending)
                            .on_change(cx, |this, enabled, _, cx| {
                                this.set_daemon_exposure_enabled(enabled, cx)
                            }),
                        ),
                ),
            )
            .when(enabled, |column| {
                column.child(
                    Surface::new()
                        .px(px(20.0))
                        .py(px(15.0))
                        .child(
                            Section::new(tr!("daemon.connection_title"))
                                .description(tr!("daemon.connection_description"))
                                .gap(px(4.0)),
                        )
                        .child(
                            FormRow::new(tr!("daemon.port"))
                                .description(tr!("daemon.port_description"))
                                .mt(px(14.0))
                                .min_h(px(0.0))
                                .p(px(0.0))
                                .items_start()
                                .control(
                                    div().flex_1().min_w_0().flex().justify_end().child(
                                        TextField::new(
                                            "daemon-port-field",
                                            self.settings_ui.daemon_port_input.clone(),
                                        )
                                        .w(px(150.0)),
                                    ),
                                ),
                        )
                        .child(
                            FormRow::new(tr!("daemon.allowed_origins"))
                                .description(tr!("daemon.allowed_origins_description"))
                                .mt(px(14.0))
                                .min_h(px(0.0))
                                .p(px(0.0))
                                .items_start()
                                .control(
                                    div().flex_1().min_w_0().flex().justify_end().child(
                                        TextField::new(
                                            "daemon-origins-field",
                                            self.settings_ui.daemon_origins_input.clone(),
                                        )
                                        .w_full()
                                        .max_w(px(360.0)),
                                    ),
                                ),
                        )
                        .child(div().mt(px(13.0)).flex().justify_end().child(apply_button)),
                )
            })
            .when(enabled, |column| {
                column.child(
                    Surface::new()
                        .px(px(20.0))
                        .py(px(15.0))
                        .child(
                            Section::new(tr!("daemon.credentials_title"))
                                .description(tr!("daemon.credentials_description"))
                                .gap(px(4.0)),
                        )
                        .child(
                            InfoRow::new(tr!("daemon.websocket_url"), mono_value(websocket_url))
                                .label_width(px(80.0))
                                .mt(px(13.0))
                                .items_center()
                                .gap(px(10.0))
                                .child(copy_url_button),
                        )
                        .child(
                            InfoRow::new(
                                tr!("daemon.token"),
                                mono_value(if token_revealed {
                                    token
                                } else {
                                    "••••••••••••••••••••••••••••••••".to_owned()
                                }),
                            )
                            .label_width(px(80.0))
                            .border_t_1()
                            .border_color(theme.border)
                            .items_center()
                            .gap(px(10.0))
                            .child(reveal_token_button)
                            .child(copy_token_button)
                            .child(regenerate_button),
                        )
                        .child(
                            div()
                                .mt(px(7.0))
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded(px(8.0))
                                .bg(theme.inset)
                                .w_full()
                                .min_w_0()
                                .flex()
                                .gap(px(8.0))
                                .child(icon("exclamationmark.triangle", 13.0, theme.warning))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.5))
                                        .line_height(px(16.0))
                                        .text_color(theme.text_secondary)
                                        .child(tr!("daemon.security_warning")),
                                ),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_appearance_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected_scheme = self.state.app_settings.theme;
        let selected_language = self.state.app_settings.language;
        let weak = cx.entity().downgrade();
        let scheme_handle = self.settings_menu_handle("color-scheme-selector", cx);
        let scheme_selector = Picker::new(
            "color-scheme-selector",
            selected_scheme.label(),
            "color-scheme-selector-menu",
            &scheme_handle,
            move |_| {
                ThemePreference::ALL
                    .into_iter()
                    .map(|preference| {
                        let weak = weak.clone();
                        MenuItem::new(preference.label(), move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.set_color_scheme(preference, window, cx);
                            });
                        })
                        .selected(preference == selected_scheme)
                    })
                    .collect()
            },
        );

        let theme_selector = (self.settings.themes.len() > 1).then(|| {
            let selected_theme = self.selected_theme();
            let selected_file = selected_theme.file.clone();
            let themes = self.settings.themes.clone();
            let weak = cx.entity().downgrade();
            let handle = self.settings_menu_handle("theme-selector", cx);
            Picker::new(
                "theme-selector",
                selected_theme.name.clone(),
                "theme-selector-menu",
                &handle,
                move |_| {
                    themes
                        .iter()
                        .map(|theme| {
                            let weak = weak.clone();
                            let file = theme.file.clone();
                            MenuItem::new(theme.name.clone(), move |window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.set_theme(file.clone(), window, cx);
                                });
                            })
                            .selected(theme.file == selected_file)
                        })
                        .collect()
                },
            )
            .max_w(px(260.0))
        });

        let selected_content_font_size = self.state.app_settings.content_font_size;
        let weak = cx.entity().downgrade();
        let content_font_size_handle = self.settings_menu_handle("content-font-size-selector", cx);
        let content_font_size_selector = Picker::new(
            "content-font-size-selector",
            font_size_label(selected_content_font_size),
            "content-font-size-selector-menu",
            &content_font_size_handle,
            move |_| {
                FONT_SIZES
                    .into_iter()
                    .map(|size| {
                        let weak = weak.clone();
                        MenuItem::new(font_size_label(size), move |_, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.set_content_font_size(size, cx);
                            });
                        })
                        .selected(size == selected_content_font_size)
                    })
                    .collect()
            },
        );

        let selected_code_font_size = self.state.app_settings.code_font_size;
        let weak = cx.entity().downgrade();
        let code_font_size_handle = self.settings_menu_handle("code-font-size-selector", cx);
        let code_font_size_selector = Picker::new(
            "code-font-size-selector",
            font_size_label(selected_code_font_size),
            "code-font-size-selector-menu",
            &code_font_size_handle,
            move |_| {
                FONT_SIZES
                    .into_iter()
                    .map(|size| {
                        let weak = weak.clone();
                        MenuItem::new(font_size_label(size), move |_, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.set_code_font_size(size, cx);
                            });
                        })
                        .selected(size == selected_code_font_size)
                    })
                    .collect()
            },
        );

        let weak = cx.entity().downgrade();
        let language_handle = self.settings_menu_handle("language-selector", cx);
        let language_selector = Picker::new(
            "language-selector",
            selected_language.label(),
            "language-selector-menu",
            &language_handle,
            move |_| {
                crate::i18n::AppLanguage::ALL
                    .into_iter()
                    .map(|language| {
                        let weak = weak.clone();
                        MenuItem::new(language.label(), move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.set_language(language, window, cx);
                            });
                        })
                        .selected(language == selected_language)
                    })
                    .collect()
            },
        );

        Surface::new()
            .mt(px(4.0))
            .when_some(theme_selector, |surface, selector| {
                surface
                    .child(
                        FormRow::new(tr!("settings.theme"))
                            .description(tr!("settings.theme_description"))
                            .control(selector),
                    )
                    .child(Divider::horizontal().inset(px(10.0)))
            })
            .child(
                FormRow::new(tr!("settings.color_scheme"))
                    .description(tr!("settings.color_scheme_description"))
                    .control(scheme_selector),
            )
            .child(Divider::horizontal().inset(px(10.0)))
            .child(
                FormRow::new(tr!("language.title"))
                    .description(tr!("language.description"))
                    .control(language_selector),
            )
            .child(Divider::horizontal().inset(px(10.0)))
            .child(
                FormRow::new(tr!("settings.content_font_size"))
                    .description(tr!("settings.content_font_size_description"))
                    .control(content_font_size_selector),
            )
            .child(Divider::horizontal().inset(px(10.0)))
            .child(
                FormRow::new(tr!("settings.code_font_size"))
                    .description(tr!("settings.code_font_size_description"))
                    .control(code_font_size_selector),
            )
            .into_any_element()
    }

    fn render_providers_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let checking = self.settings.providers.detection_remaining > 0;
        let checked_label = self
            .settings
            .providers
            .detection_checked_at
            .filter(|_| !checking)
            .map(|checked_at| detection_checked_label(checked_at.elapsed()));

        let refresh = Button::form(
            "refresh-providers",
            if checking {
                tr!("common.checking")
            } else {
                tr!("common.refresh")
            },
            cx,
        )
        .icon(icon("arrow.clockwise", 11.0, theme.text))
        .loading(checking)
        .disabled(checking)
        .on_activation(cx, |this, _, cx| {
            this.refresh_provider_detection(None);
            cx.notify();
        });

        let mut rows = div().mt(px(4.0)).flex().flex_col();
        let provider_count = ProviderKind::ALL.len();
        for (index, kind) in ProviderKind::ALL.into_iter().enumerate() {
            let probe = self.provider_probe(kind);
            let installed = probe.is_some_and(|probe| probe.installed);
            let binary_path = probe
                .filter(|probe| probe.installed)
                .and_then(|probe| probe.path.as_deref())
                .map(|path| abbreviate_home_path(path, self.shell_model.home_directory.as_deref()));
            let model_count = probe.map(|probe| probe.models.len()).unwrap_or(0);
            let version = self
                .settings
                .providers
                .versions
                .get(&kind)
                .and_then(|version| version.clone());
            let disabled = self.state.disabled_providers.contains(&kind);

            let dot_color = if !installed {
                theme.text_ghost
            } else if disabled {
                theme.warning
            } else {
                theme.success
            };

            let detail: AnyElement = if installed {
                let mut parts = Vec::new();
                if let Some(path) = binary_path {
                    parts.push(path);
                }
                if disabled {
                    parts.push(tr!("providers.disabled_for_new_tasks"));
                } else if model_count > 0 {
                    parts.push(if model_count == 1 {
                        tr!("providers.model_count_one", count = model_count)
                    } else {
                        tr!("providers.model_count_many", count = model_count)
                    });
                }
                div()
                    .truncate()
                    .child(SharedString::from(parts.join("  ·  ")))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_baseline()
                    .child(SharedString::from(tr!(
                        "providers.not_detected_as",
                        command = kind.command()
                    )))
                    .into_any_element()
            };

            let toggle_on = !disabled;
            let toggle = Self::settings_toggle(
                SharedString::from(format!("provider-enabled-{}", kind.id())),
                kind.display_name(),
                toggle_on,
            )
            .on_change(cx, move |this, enabled, _, cx| {
                this.set_provider_enabled(kind, enabled, cx)
            });

            let expanded = self.settings_ui.expanded_provider == Some(kind);
            let expand_button = IconButton::new(
                SharedString::from(format!("provider-expand-{}", kind.id())),
                icon(
                    if expanded {
                        "chevron.down"
                    } else {
                        "chevron.right"
                    },
                    13.0,
                    theme.text_tertiary,
                ),
            )
            .on_activation(cx, move |this, window, cx| {
                this.toggle_provider_expanded(kind, window, cx)
            });

            let header = FormRow::new(kind.display_name())
                .label_content(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(7.0))
                        .child(
                            div()
                                .text_style(TextStyle::BODY)
                                .text_color(if installed {
                                    theme.text
                                } else {
                                    theme.text_secondary
                                })
                                .child(kind.display_name()),
                        )
                        .when_some(version, |element, version| {
                            element.child(
                                div()
                                    .text_style(TextStyle::BODY)
                                    .text_color(theme.text_tertiary)
                                    .child(SharedString::from(format!("v{version}"))),
                            )
                        }),
                )
                .description_content(
                    div()
                        .text_style(TextStyle::SUBHEADLINE)
                        .text_color(theme.text_tertiary)
                        .child(detail),
                )
                .leading(
                    div()
                        .relative()
                        .w(px(30.0))
                        .h(px(30.0))
                        .flex_none()
                        .rounded(px(7.0))
                        .bg(theme.overlay)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(provider_mark(
                            kind,
                            16.0,
                            provider_color(&theme, kind).opacity(if installed { 1.0 } else { 0.5 }),
                        ))
                        .child(
                            div()
                                .absolute()
                                .bottom(px(-2.0))
                                .right(px(-2.0))
                                .w(px(10.0))
                                .h(px(10.0))
                                .rounded_full()
                                .border_2()
                                .border_color(theme.raised)
                                .bg(dot_color),
                        ),
                )
                .min_h(px(0.0))
                .p(px(0.0))
                .gap(px(12.0))
                .control(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(expand_button)
                        .when(installed, |controls| controls.child(toggle)),
                );

            rows = rows.child(
                div()
                    .py(px(11.0))
                    .flex()
                    .flex_col()
                    .when(index + 1 != provider_count, |element| {
                        element.border_b_1().border_color(theme.border)
                    })
                    .child(header)
                    .when(expanded, |element| {
                        element.child(self.render_provider_expanded_settings(kind, theme, cx))
                    }),
            );
        }

        Surface::new()
            .mt(px(4.0))
            .px(px(10.0))
            .py(px(10.0))
            .child(
                FormRow::new(tr!("providers.coding_agents"))
                    .description(tr!("providers.description"))
                    .min_h(px(0.0))
                    .p(px(0.0))
                    .items_start()
                    .gap(px(20.0))
                    .control(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(6.0))
                            .child(refresh)
                            .when_some(checked_label, |element, label| {
                                element.child(Label::new(label).text_color(theme.text_ghost))
                            }),
                    ),
            )
            .child(rows)
            .into_any_element()
    }

    /// The expanded row's settings body: the binary override for this
    /// provider, with the detection result as its caption.
    fn render_provider_expanded_settings(
        &self,
        kind: ProviderKind,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Section {
        let override_value = self.state.provider_binary_overrides.get(&kind).cloned();
        let full_path = self
            .provider_probe(kind)
            .filter(|probe| probe.installed)
            .and_then(|probe| probe.path.as_ref())
            .map(|path| path.display().to_string());

        let caption = match (&override_value, full_path) {
            (Some(_), Some(path)) => tr!("providers.using_override", path = path),
            (Some(_), None) => tr!("providers.invalid_override"),
            (None, Some(path)) => tr!("providers.detected_at", path = path),
            (None, None) => tr!("providers.searches_path", command = kind.command()),
        };

        let reset = Button::form(
            SharedString::from(format!("provider-path-reset-{}", kind.id())),
            tr!("common.reset"),
            cx,
        )
        .on_activation(cx, |this, _, cx| {
            this.settings_ui
                .provider_path_input
                .update(cx, |input, cx| input.clear(cx));
            this.apply_provider_path_override(cx);
        });

        Section::new(tr!("providers.binary_path"))
            .description(tr!(
                "providers.binary_path_description",
                provider = kind.short_name()
            ))
            .mt(px(10.0))
            .pl(px(42.0))
            .child(
                div()
                    .mt(px(3.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        TextField::new(
                            SharedString::from(format!("provider-path-field-{}", kind.id())),
                            self.settings_ui.provider_path_input.clone(),
                        )
                        .flex_1()
                        .max_w(px(430.0)),
                    )
                    .when(override_value.is_some(), |element| element.child(reset)),
            )
            .child(
                div()
                    .text_size(sp(12.5))
                    .text_color(theme.text_ghost)
                    .child(SharedString::from(caption)),
            )
    }

    fn toggle_provider_expanded(
        &mut self,
        provider: ProviderKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Commit any pending edit for the previously expanded provider before
        // the input is handed to another row.
        self.apply_provider_path_override(cx);
        if self.settings_ui.expanded_provider == Some(provider) {
            self.settings_ui.expanded_provider = None;
        } else {
            self.settings_ui.expanded_provider = Some(provider);
            let override_value = self
                .state
                .provider_binary_overrides
                .get(&provider)
                .cloned()
                .unwrap_or_default();
            self.settings_ui
                .provider_path_input
                .update(cx, |input, cx| input.set_content(override_value, cx));
            let focus = self.settings_ui.provider_path_input.read(cx).focus();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn render_computer_use_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let enabled = self.state.computer_use_enabled;
        let grants = &self.state.computer_use_allowed_apps;
        let mut allowed_apps = v_stack().gap(px(1.0));
        for (index, grant) in grants.iter().enumerate() {
            let key = grant.key();
            let is_last = index + 1 == grants.len();
            let app_icon = self.computer_use_app_icon(&grant.bundle_id, cx);
            allowed_apps = allowed_apps.child(
                FormRow::new(grant.app_name.clone())
                    .description(grant.bundle_id.clone())
                    .min_h(px(0.0))
                    .px(px(0.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .when(!is_last, |row| row.border_b_1().border_color(theme.border))
                    .leading(
                        div()
                            .size(px(32.0))
                            .flex_none()
                            .rounded(px(7.0))
                            .when_some(app_icon, |tile, app_icon| {
                                tile.child(img(app_icon).size_full().rounded(px(7.0)))
                            }),
                    )
                    .control(
                        Button::form(
                            SharedString::from(format!("revoke-computer-app-{key}")),
                            tr!("common.revoke"),
                            cx,
                        )
                        .hover(|style| style.text_color(theme.danger))
                        .on_activation(cx, move |this, _, cx| this.revoke_computer_app(&key, cx)),
                    ),
            );
        }
        let label = tr!("computer_use.allow_apps");
        let access = Surface::new()
            .child(
                FormRow::new(label.clone())
                    .description(tr!("computer_use.availability"))
                    .control(
                        Self::settings_toggle("computer-use-enabled", label, enabled)
                            .on_change(cx, |this, enabled, _, cx| {
                                this.set_computer_use_enabled(enabled, cx)
                            }),
                    ),
            )
            .when(enabled, |surface| {
                let permissions = &self.settings.permissions.snapshot;
                let pending = self.settings.permissions.request_pending;
                let recheck = Button::form(
                    "recheck-computer-permissions",
                    if pending {
                        tr!("common.checking")
                    } else {
                        tr!("common.recheck")
                    },
                    cx,
                )
                .disabled(pending)
                .on_activation(cx, |this, _, cx| {
                    this.request_computer_permissions(false, cx)
                });
                surface
                    .child(Divider::horizontal().inset(px(10.0)))
                    .child(permission_status_row(
                        tr!("computer_use.screen_recording"),
                        tr!("computer_use.screen_recording_description"),
                        permissions.screen_recording,
                        "screen-recording-settings",
                        theme,
                        cx,
                    ))
                    .child(Divider::horizontal().inset(px(10.0)))
                    .child(permission_status_row(
                        tr!("computer_use.accessibility"),
                        tr!("computer_use.accessibility_description"),
                        permissions.accessibility,
                        "accessibility-settings",
                        theme,
                        cx,
                    ))
                    .child(div().px(px(10.0)).pb(px(10.0)).flex().child(recheck))
            });
        v_stack()
            .mt(px(4.0))
            .w_full()
            .gap(px(12.0))
            .child(access)
            .when(!grants.is_empty(), |column| {
                column.child(
                    Surface::new()
                        .px(px(10.0))
                        .py(px(10.0))
                        .child(
                            Section::new(tr!("computer_use.always_allowed_apps"))
                                .description(tr!("computer_use.always_allowed_apps_description"))
                                .gap(px(4.0)),
                        )
                        .child(allowed_apps),
                )
            })
            .into_any_element()
    }
}

/// Sizes offered by the font-size dropdowns. A hand-edited `app.json` may
/// hold values outside this list; they render as-is and simply select
/// nothing here.
const FONT_SIZES: [f32; 8] = [11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 18.0, 20.0];

fn font_size_label(size: f32) -> String {
    if size.fract() == 0.0 {
        format!("{size:.0} px")
    } else {
        format!("{size} px")
    }
}

/// "Checked …" caption for the Providers page. Recomputed whenever the page
/// redraws; precision beyond the minute is noise here.
fn detection_checked_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 90 {
        tr!("providers.checked_just_now")
    } else if seconds < 3600 {
        tr!("providers.checked_minutes_ago", count = seconds / 60)
    } else {
        tr!("providers.checked_hours_ago", count = seconds / 3600)
    }
}

/// Keep the full binary path, abbreviating only the user's home directory.
fn abbreviate_home_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(relative) if relative.as_os_str().is_empty() => "~".to_owned(),
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

fn permission_status_row(
    name: String,
    description: String,
    granted: bool,
    id: &'static str,
    theme: Theme,
    cx: &mut Context<Michelle>,
) -> FormRow {
    let status = if granted {
        div()
            .id(id)
            .h(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_style(TextStyle::BODY)
            .text_color(theme.success)
            .child(icon("checkmark", 12.0, theme.success))
            .child(tr!("computer_use.access_granted"))
            .into_any_element()
    } else {
        Button::form(id, tr!("computer_use.grant_access"), cx)
            .on_activation(cx, |this, _, cx| {
                this.request_computer_permissions(true, cx)
            })
            .into_any_element()
    };
    FormRow::new(name).description(description).control(status)
}

#[cfg(test)]
mod tests {
    use super::{
        SettingsPage, abbreviate_home_path, settings_navigation_target, visible_settings_pages,
    };
    use std::path::Path;

    #[test]
    fn navigation_wraps_and_supports_home_end() {
        use SettingsPage::{Appearance, ComputerUse, Daemon, General, Providers, Skills, Usage};

        let pages = visible_settings_pages()
            .map(|(page, ..)| page)
            .collect::<Vec<_>>();
        assert_eq!(
            pages,
            [
                General,
                Appearance,
                Providers,
                Skills,
                Usage,
                Daemon,
                ComputerUse
            ]
        );
        for (current, key, expected) in [
            (General, "down", Some(Appearance)),
            (ComputerUse, "down", Some(General)),
            (General, "up", Some(ComputerUse)),
            (Skills, "home", Some(General)),
            (Appearance, "end", Some(ComputerUse)),
            (Appearance, "enter", None),
            (Appearance, "space", None),
        ] {
            assert_eq!(settings_navigation_target(&pages, current, key), expected);
        }
        for key in ["up", "down", "home", "end"] {
            assert_eq!(settings_navigation_target(&[], General, key), None);
        }
    }

    #[test]
    fn provider_paths_abbreviate_only_the_home_prefix() {
        let home = Path::new("/Users/example");

        assert_eq!(
            abbreviate_home_path(Path::new("/Users/example/.local/bin/amp"), Some(home)),
            "~/.local/bin/amp"
        );
        assert_eq!(
            abbreviate_home_path(Path::new("/opt/homebrew/bin/codex"), Some(home)),
            "/opt/homebrew/bin/codex"
        );
    }
}
