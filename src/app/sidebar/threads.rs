use super::*;
use crate::platform::ClockFormat;
use crate::ui::sidebar::SIDEBAR_FOCUS_RING_WIDTH;
use crate::ui::squircle::SquircleExt;
use crate::ui::toolbar::ToolbarButton;
use chrono::{FixedOffset, NaiveDate, TimeZone};

fn format_sidebar_thread_date(
    time: DateTime<FixedOffset>,
    today: NaiveDate,
    locale: &str,
    clock_format: ClockFormat,
) -> String {
    let date = time.date_naive();
    if date == today {
        return time.format(clock_format.pattern()).to_string();
    }
    if today.pred_opt() == Some(date) {
        return tr!("time.yesterday", locale = locale);
    }
    time.format("%d.%m.%Y").to_string()
}

fn load_sidebar_thread_dates(
    timestamps: &[(Uuid, u64)],
    locale: &str,
    clock_format: ClockFormat,
) -> (HashMap<Uuid, SharedString>, u64) {
    // Resolving local offsets can read the system timezone database.
    let now = Local::now();
    let today = now.date_naive();
    let labels = timestamps
        .iter()
        .map(|&(id, timestamp)| {
            let label = i64::try_from(timestamp)
                .ok()
                .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
                .map(|utc| {
                    format_sidebar_thread_date(
                        utc.with_timezone(&Local).fixed_offset(),
                        today,
                        locale,
                        clock_format,
                    )
                })
                .unwrap_or_default();
            (id, SharedString::from(label))
        })
        .collect();
    let refresh_at = today
        .succ_opt()
        .and_then(|tomorrow| tomorrow.and_hms_opt(0, 0, 0))
        .and_then(|midnight| Local.from_local_datetime(&midnight).earliest())
        .map_or(now.timestamp() + 3600, |time| time.timestamp()) as u64;
    (labels, refresh_at)
}

impl SidebarScope {
    fn follows_session(self, session: &AgentSession) -> bool {
        self != Self::Active || session.has_started()
    }

    fn shows_project_name(self) -> bool {
        !matches!(self, Self::Project(_))
    }

    fn thread_height(self) -> Pixels {
        px(if self.shows_project_name() {
            SIDEBAR_THREAD_HEIGHT
        } else {
            36.0
        })
    }

    pub(super) fn thread_list_row_height(self) -> Pixels {
        self.thread_height() + px(SIDEBAR_SESSION_ROW_GAP)
    }

    pub(super) fn row(self) -> SidebarRow {
        match self {
            Self::Project(group) => SidebarRow::Header(group),
            Self::Folder(id) => SidebarRow::Collection(SidebarCollection::Group(id)),
            _ => SidebarRow::Filter(self),
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Waiting => "sidebar-waiting",
            Self::Active => "sidebar-active",
            Self::Project(_) | Self::Folder(_) => unreachable!(),
        }
    }

    pub(super) fn label(self, app: &Michelle) -> String {
        match self {
            Self::Waiting => tr!("sidebar.waiting_for_you"),
            Self::Active => tr!("sidebar.active"),
            Self::Folder(id) => app
                .state
                .sidebar_project_groups
                .iter()
                .find(|group| group.id == id)
                .map(|group| group.name.clone())
                .unwrap_or_else(|| tr!("sidebar.projects")),
            Self::Project(SidebarGroup::Projectless) => tr!("sidebar.chats"),
            Self::Project(SidebarGroup::Project(id)) => app
                .sidebar_thread_project(id)
                .map(|project| app.state.project_name(project).to_owned())
                .unwrap_or_else(|| tr!("project.no_project_name")),
        }
    }
}

pub(super) fn sync_sidebar_list(
    list: &ListState,
    cache: &RefCell<Vec<SidebarRow>>,
    rows: &[SidebarRow],
    height: Pixels,
) {
    let mut cached = cache.borrow_mut();
    if cached.as_slice() == rows {
        return;
    }
    let old_count = cached.len();
    let prefix = cached.iter().zip(rows).take_while(|(a, b)| a == b).count();
    let suffix = cached[prefix..]
        .iter()
        .rev()
        .zip(rows[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    *cached = rows.to_vec();
    if old_count == 0 {
        list.reset_with_uniform_height(rows.len(), height);
    } else {
        list.splice(prefix..old_count - suffix, rows.len() - prefix - suffix);
        list.clone().with_uniform_item_height(height);
    }
}

impl Michelle {
    pub(super) fn sidebar_thread_rows_cached(&self) -> Rc<Vec<SidebarRow>> {
        self.sidebar_rows_cached();
        self.sidebar_model.threads.borrow().rows.clone()
    }

    pub(super) fn sidebar_thread_session(&self, id: Uuid) -> Option<&AgentSession> {
        let index = *self
            .sidebar_model
            .threads
            .borrow()
            .session_indices
            .get(&id)?;
        self.state
            .sessions
            .get(index)
            .filter(|session| session.id == id)
    }

    pub(super) fn sidebar_thread_project(&self, id: Uuid) -> Option<&Project> {
        let index = *self
            .sidebar_model
            .threads
            .borrow()
            .project_indices
            .get(&id)?;
        self.state
            .projects
            .get(index)
            .filter(|project| project.id == id)
    }

    pub(super) fn set_sidebar_scope(&mut self, scope: SidebarScope, cx: &mut Context<Self>) {
        if self.sidebar_ui.scope == scope {
            return;
        }
        self.commit_sidebar_rename(cx);
        let height_changed = self.sidebar_ui.scope.thread_height() != scope.thread_height();
        self.sidebar_ui.scope = scope;
        self.sidebar_model.rows_fingerprint.set(None);
        let rows = self.sidebar_thread_rows_cached();
        if height_changed {
            self.sidebar_ui
                .thread_list
                .reset_with_uniform_height(rows.len(), scope.thread_list_row_height());
            *self.sidebar_ui.thread_row_cache.borrow_mut() = rows.as_ref().clone();
        } else {
            self.sync_sidebar_thread_rows(&rows);
        }
        self.sidebar_ui.thread_list.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: Pixels::ZERO,
        });
        cx.notify();
    }

    pub(in crate::app) fn show_sidebar_session(
        &mut self,
        session_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        let rows = self.sidebar_thread_rows_cached();
        if sidebar_session_row_index(&rows, session_id).is_none()
            && let Some(session) = self.sidebar_thread_session(session_id)
            && self.sidebar_ui.scope.follows_session(session)
            && !self
                .state
                .sidebar_hidden_projects
                .contains(&session.project_id)
        {
            let project_id = session.project_id;
            let group = if self
                .sidebar_model
                .projectless_projects
                .borrow()
                .contains(&project_id)
            {
                SidebarGroup::Projectless
            } else {
                let folder = SidebarCollection::for_project(&self.state, project_id);
                self.set_sidebar_collection_collapsed(folder, false, cx);
                SidebarGroup::Project(project_id)
            };
            self.set_sidebar_scope(SidebarScope::Project(group), cx);
        }
        self.reveal_sidebar_session(session_id);
    }

    pub(super) fn sync_sidebar_thread_rows(&self, rows: &[SidebarRow]) {
        sync_sidebar_list(
            &self.sidebar_ui.thread_list,
            &self.sidebar_ui.thread_row_cache,
            rows,
            self.sidebar_ui.scope.thread_list_row_height(),
        );
    }

    pub(super) fn focus_sidebar_threads(
        &mut self,
        scope: SidebarScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_sidebar_scope(scope, cx);
        let rows = self.sidebar_thread_rows_cached();
        let target = self
            .sessions
            .activation
            .pending
            .map(|pending| pending.session_id)
            .or(self.state.selected_session)
            .and_then(|id| sidebar_session_row_index(&rows, id))
            .and_then(|index| rows.get(index))
            .or_else(|| rows.first());
        if let Some(&row) = target {
            self.focus_sidebar_row(row, window, cx);
        } else {
            let focus = self.transcript_control_focus("sidebar-compose", cx);
            window.on_next_frame(move |window, cx| window.focus(&focus, cx));
            cx.notify();
        }
    }

    pub(super) fn sidebar_scope_key_down(
        &mut self,
        scope: SidebarScope,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_navigation_key_down(scope.row(), event, window, cx) {
            return;
        }
        if event.keystroke.key == "right" && !event.keystroke.modifiers.modified() {
            self.focus_sidebar_threads(scope, window, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn render_sidebar_filter(
        &self,
        scope: SidebarScope,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::current(cx);
        let count = self.sidebar_model.threads.borrow().waiting;
        let focus = self
            .menu_handle(scope.key(), cx)
            .trigger_focus_handle()
            .clone();
        sidebar_item(
            scope.key(),
            if scope == SidebarScope::Waiting {
                "tray"
            } else {
                "bolt"
            },
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(4.0))
                .child(div().truncate().child(scope.label(self)))
                .when(scope == SidebarScope::Waiting && count > 0, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_color(theme.text_secondary)
                            .child(count.to_string()),
                    )
                }),
            SidebarItemProps {
                selected: self.sidebar_ui.scope == scope,
                disclosure: SidebarDisclosure::Reserved,
                ..Default::default()
            },
            &crate::ui::UiColors::from(theme),
        )
        .children(
            self.sidebar_header_task_counts(scope.row(), scope == SidebarScope::Active)
                .map(|counts| render_sidebar_task_counts(counts, &theme)),
        )
        .track_focus(&focus)
        .tab_index(0)
        .tab_stop(true)
        .on_click(cx.listener(move |this, _, _, cx| this.set_sidebar_scope(scope, cx)))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            this.sidebar_scope_key_down(scope, event, window, cx);
        }))
    }

    fn refresh_sidebar_thread_dates(&self, cx: &mut Context<Self>) {
        let timestamps = self.sidebar_model.threads.borrow().timestamps.clone();
        let locale = rust_i18n::locale();
        let clock_format = ClockFormat::current(cx);
        let mut dates = self.sidebar_model.thread_dates.borrow_mut();
        let same_input = dates
            .timestamps
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, &timestamps))
            && dates.locale == locale.as_ref()
            && dates.clock_format == clock_format;
        if same_input && dates.refresh_at.is_none_or(|at| at > unix_time()) {
            return;
        }

        dates.timestamps = Some(timestamps.clone());
        dates.locale = locale.to_string();
        dates.clock_format = clock_format;
        dates.refresh_at = None;
        dates.generation = dates.generation.wrapping_add(1);
        let generation = dates.generation;
        if timestamps.is_empty() {
            dates.labels.clear();
            return;
        }

        let locale = dates.locale.clone();
        cx.spawn(async move |this, cx| {
            let (labels, refresh_at) = cx
                .background_executor()
                .spawn(async move { load_sidebar_thread_dates(&timestamps, &locale, clock_format) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut dates = this.sidebar_model.thread_dates.borrow_mut();
                if dates.generation == generation {
                    dates.labels = labels;
                    dates.refresh_at = Some(refresh_at);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_sidebar_threads(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::current(cx);
        let scope = self.sidebar_ui.scope;
        let rows = self.sidebar_model.threads.borrow().rows.clone();
        self.refresh_sidebar_thread_dates(cx);
        let count = rows.len();
        self.sync_sidebar_thread_rows(&rows);
        if count > 0
            && self.sidebar_ui.thread_list.viewport_bounds().size.height <= Pixels::ZERO
            && let Some(id) = self
                .state
                .selected_session
                .filter(|id| sidebar_session_row_index(&rows, *id).is_some())
        {
            let weak = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if this.state.selected_session == Some(id) {
                        this.reveal_sidebar_session(id);
                        cx.notify();
                    }
                });
            });
        }
        let scrolled = count > 0
            && self
                .sidebar_ui
                .thread_list
                .scroll_px_offset_for_scrollbar()
                .y
                < px(-0.5);
        let waiting = self.sidebar_model.threads.borrow().waiting;
        let thread_count = if count == 1 {
            tr!("sidebar.one_thread")
        } else {
            tr!("sidebar.thread_count", count = count)
        };
        let summary = if scope == SidebarScope::Active && waiting > 0 {
            tr!(
                "sidebar.active_summary",
                threads = thread_count,
                waiting = waiting
            )
        } else {
            thread_count
        };
        let compose_focus = self.transcript_control_focus("sidebar-compose", cx);
        let compose_label: SharedString = tr!("menu.new_task").into();
        let compose =
            move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| match scope {
                SidebarScope::Project(group) => {
                    this.open_new_task_for_sidebar_group(group, window, cx)
                }
                _ => this.new_session_action(&NewSession, window, cx),
            };
        let weak = cx.entity().downgrade();
        let compose_button = if let Some(button) = self.glass_circle(
            crate::platform::ToolbarControl::NewChat,
            "square.and.pencil",
            compose_label.clone(),
            move |window, cx| {
                let _ = weak.update(cx, |this, cx| compose(this, window, cx));
            },
            window,
            cx,
        ) {
            button
                .track_focus(&compose_focus)
                .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent).inset()]))
                .tab_index(0)
                .tab_stop(true)
                .on_activation(cx, compose)
                .into_any_element()
        } else {
            ToolbarButton::new("sidebar-compose", "square.and.pencil")
                .circular()
                .track_focus(&compose_focus)
                .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent).inset()]))
                .tooltip(compose_label)
                .on_activation(cx, compose)
                .into_any_element()
        };
        let entity = cx.entity().downgrade();
        div()
            .id("sidebar-threads")
            .relative()
            .h_full()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_l(px(0.5))
            .border_color(theme.sidebar_border)
            .child(
                div()
                    .h(px(TOOLBAR_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pl(px(12.0))
                    .pr(px(8.0))
                    .relative()
                    .when(scrolled, |header| {
                        header.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .w_full()
                                .h(px(0.5))
                                .bg(theme.border),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(scope.label(self)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TextStyle::CAPTION_1)
                                    .text_color(theme.text_secondary)
                                    .child(summary),
                            ),
                    )
                    .child(compose_button),
            )
            .child(
                div()
                    .id("sidebar-thread-list")
                    .track_focus(&self.sidebar_ui.thread_list_focus)
                    .tab_index(0)
                    .tab_stop(false)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .when(count > 0, |body| {
                        body.child(
                            list(
                                self.sidebar_ui.thread_list.clone(),
                                move |index, window, cx| {
                                    div()
                                        .w_full()
                                        .px(px(8.0))
                                        .children(entity.upgrade().map(|entity| {
                                            entity.update(cx, |this, cx| {
                                                this.sidebar_row(index, &rows, window, cx)
                                            })
                                        }))
                                        .into_any_element()
                                },
                            )
                            .size_full()
                            .py(px(SIDEBAR_FOCUS_RING_WIDTH)),
                        )
                        .child(scrollbar::vertical(
                            &self.sidebar_ui.thread_list,
                            &self.sidebar_ui.thread_scrollbar,
                        ))
                    }),
            )
            .child(self.render_panel_resize_handle(
                "sidebar-navigation-resize-handle",
                PanelResizeTarget::SidebarNavigation,
                cx,
            ))
    }

    pub(super) fn render_sidebar_session_item(
        &self,
        sidebar_row: SidebarRow,
        interactive: bool,
        show_separator: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_padding = px(6.0);
        let status_width = px(13.0);
        let status_gap = px(5.0);
        let theme = Theme::current(cx);
        let Some(session_id) = sidebar_row.session_id() else {
            return div().into_any_element();
        };
        let session_key = SidebarRow::session_key(session_id);
        let Some(session) = self.sidebar_thread_session(session_id) else {
            return div().into_any_element();
        };
        let scope = self.sidebar_ui.scope;
        let menu = self.menu_handle(session_key.clone(), cx);
        let row_focus = menu.trigger_focus_handle().clone();
        let Some(date) = self
            .sidebar_model
            .thread_dates
            .borrow()
            .label_for(session_id)
        else {
            return div()
                .id(SharedString::from(session_key))
                .h(scope.thread_list_row_height())
                .when(interactive, |row| {
                    row.track_focus(&row_focus).tab_index(0).tab_stop(true)
                })
                .into_any_element();
        };
        let selected = interactive
            && sidebar_session_selected(
                self.state.selected_session,
                self.sessions
                    .activation
                    .pending
                    .map(|pending| pending.session_id),
                session_id,
            );
        let working = matches!(
            session.status,
            SessionStatus::Connecting | SessionStatus::Working
        );
        let rename_input = (interactive && self.sidebar_ui.rename_row == Some(sidebar_row))
            .then(|| self.sidebar_ui.rename_input.clone());
        let renaming = rename_input.is_some();
        let active_selection = selected
            && window.is_window_active()
            && self
                .sidebar_ui
                .thread_list_focus
                .contains_focused(window, cx);
        let title_color = if active_selection {
            gpui::white()
        } else {
            theme.text
        };
        let detail_color = if active_selection {
            gpui::white().opacity(0.9)
        } else {
            theme.text_secondary
        };
        let title = if let Some(rename_input) = rename_input {
            div()
                .id(SharedString::from(format!("rename-field-{session_key}")))
                .key_context(SIDEBAR_RENAME_PARENT_CONTEXT)
                .on_action(cx.listener(|this, _: &CancelSidebarRename, window, cx| {
                    this.cancel_sidebar_rename(window, cx);
                }))
                .h(px(18.0))
                .w_full()
                .min_w_0()
                .px(px(4.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(transparent_black())
                .shadow(vec![sidebar_focus_ring(theme.accent)])
                .bg(theme.inset)
                .flex()
                .items_center()
                .text_style(TextStyle::BODY)
                .text_color(theme.text)
                .child(rename_input)
                .into_any_element()
        } else {
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .line_clamp(1)
                .text_style(TextStyle::BODY)
                .text_color(title_color)
                .child(SharedString::from(localized_session_title(session)))
                .into_any_element()
        };
        let michelle = cx.entity().downgrade();
        let keyboard_menu = menu.clone();
        let unseen = self.notifications.unseen_completions.contains(&session_id);
        let status_color = if active_selection {
            title_color
        } else {
            status_color(&theme, session.status)
        };
        let status = div()
            .id("thread-status")
            .absolute()
            .top_0()
            .left(-(status_width + status_gap))
            .w(status_width)
            .h_full()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .when(working, |slot| {
                slot.child(motion::spinner_slow(13.0, status_color))
            })
            .when(unseen && !working, |slot| {
                slot.tooltip(Tooltip::text(tr!("sidebar.status_unseen")))
                    .child(div().size(px(8.0)).rounded_full().bg(if selected {
                        title_color
                    } else {
                        theme.accent
                    }))
            })
            .when(
                !unseen && session.status == SessionStatus::Waiting,
                |slot| slot.child(icon("exclamationmark.circle", 12.0, status_color)),
            )
            .when(
                !unseen && session.status == SessionStatus::Background,
                |slot| slot.child(icon("hourglass", 12.0, status_color)),
            )
            .when(!unseen && session.status == SessionStatus::Failed, |slot| {
                slot.child(icon("xmark", 12.0, status_color))
            });
        let project_name = scope.shows_project_name().then(|| {
            self.sidebar_thread_project(session.project_id)
                .filter(|project| {
                    !self
                        .sidebar_model
                        .projectless_projects
                        .borrow()
                        .contains(&project.id)
                })
                .map(|project| self.state.project_name(project).to_owned())
                .unwrap_or_else(|| tr!("project.no_project_name"))
        });
        let row = div()
            .id(SharedString::from(session_key.clone()))
            .h(scope.thread_height())
            .min_w_0()
            .w_full()
            .flex()
            .items_center()
            .px(row_padding)
            .rounded(px(8.0))
            .squircle()
            .when(selected, |row| row.bg(theme.sidebar_thread_selection(active_selection)))
            .child(
                div()
                    .flex_1()
                    .ml(status_width + status_gap)
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .relative()
                            .child(status)
                            .items_baseline()
                            .gap(px(5.0))
                            .line_height(px(17.0))
                            .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(
                                div()
                                    .flex_none()
                                    .text_style(TextStyle::SUBHEADLINE)
                                    // GPUI aligns the text boxes at their bottom edges.
                                    .line_height(px(14.5))
                                    .text_color(detail_color)
                                    .child(date),
                            ),
                    )
                    .children(project_name.map(|name| {
                        div()
                            .truncate()
                            .line_height(px(15.0))
                            .text_style(TextStyle::SUBHEADLINE)
                            .text_color(detail_color)
                            .child(name)
                    })),
            )
            .when(interactive && !renaming, |element| {
                element
                    .track_focus(&row_focus)
                    .tab_index(0)
                    .tab_stop(true)
                    .focus_visible(|style| {
                        style.shadow(vec![sidebar_focus_ring(if active_selection {
                            title_color
                        } else {
                            theme.accent
                        })])
                    })
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if this.sidebar_navigation_key_down(sidebar_row, event, window, cx) {
                            return;
                        }
                        let key = event.keystroke.key.as_str();
                        if (key == "enter" && event.keystroke.modifiers.control)
                            || (key == "f10" && event.keystroke.modifiers.shift)
                        {
                            keyboard_menu.open_context_menu(window, cx);
                            cx.stop_propagation();
                        } else if key == "left" && !event.keystroke.modifiers.modified() {
                            this.focus_sidebar_scope(window, cx);
                            cx.stop_propagation();
                        } else if key == "f2" {
                            this.begin_sidebar_rename(sidebar_row, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, event, window, cx| {
                        this.select_session(session_id, cx);
                        if matches!(event, gpui::ClickEvent::Keyboard(event) if event.button == gpui::KeyboardButton::Enter) {
                            this.focus_composer_action(&FocusComposer, window, cx);
                        }
                    }))
            });
        if !interactive {
            return div()
                .w_full()
                .pb(px(SIDEBAR_SESSION_ROW_GAP))
                .child(row)
                .into_any_element();
        }
        let row = if !renaming {
            self.sidebar_reorderable_row(
                row,
                sidebar_row,
                localized_session_title(session).into(),
                self.sidebar_session_can_move_to_project(session),
                cx,
            )
        } else {
            row
        };
        let row = if renaming {
            div()
                .w_full()
                .child(row)
                .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                    if this.sidebar_ui.rename_row == Some(sidebar_row) {
                        this.commit_sidebar_rename(cx);
                    }
                }))
                .into_any_element()
        } else {
            context_menu(
                div().w_full().child(row),
                SharedString::from(format!("menu-{session_key}")),
                &menu,
                move |_| {
                    let rename_michelle = michelle.clone();
                    let remove_michelle = michelle.clone();
                    vec![
                        MenuItem::new(tr!("common.rename"), move |window, cx| {
                            let _ = rename_michelle.update(cx, |michelle, cx| {
                                michelle.begin_sidebar_rename(sidebar_row, window, cx);
                            });
                        }),
                        MenuItem::Separator,
                        MenuItem::new(tr!("common.remove"), move |_, cx| {
                            let _ = remove_michelle
                                .update(cx, |michelle, cx| michelle.remove_session(session_id, cx));
                        }),
                    ]
                },
            )
        };

        div()
            .w_full()
            .pb(px(SIDEBAR_SESSION_ROW_GAP))
            .child(row)
            .when(show_separator, |container| {
                container.relative().child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(row_padding + status_width + status_gap)
                        .right(row_padding)
                        .h(px(0.5))
                        .bg(theme.border),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_sidebar_keeps_its_scope_when_opening_a_draft() {
        let project_id = Uuid::new_v4();
        let mut session = AgentSession::new(project_id, ProviderKind::Codex);
        assert!(!SidebarScope::Active.follows_session(&session));
        assert!(SidebarScope::Project(SidebarGroup::Project(project_id)).follows_session(&session));

        session
            .messages
            .push(Message::new(MessageRole::User, "Hello"));
        assert!(SidebarScope::Active.follows_session(&session));
    }

    #[test]
    fn sidebar_thread_date_stays_visible_during_hydration() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        session.detail_loaded = false;
        session.last_reply_at = Some(120);
        session.last_message_at = Some(110);
        assert_eq!(sidebar_thread_timestamp(&session), 110);
        let mut dates = SidebarThreadDates::default();
        dates.labels.insert(session.id, "14:30".into());

        let mut message = Message::new(MessageRole::Assistant, "Reply");
        message.created_at = 110;
        session.messages.push(message);
        session.detail_loaded = true;
        assert_eq!(sidebar_thread_timestamp(&session), 110);
        assert_eq!(dates.label_for(session.id).as_deref(), Some("14:30"));

        dates.labels.insert(session.id, "14:29".into());
        assert_eq!(dates.label_for(session.id).as_deref(), Some("14:29"));
    }

    #[test]
    fn sidebar_thread_dates_follow_local_calendar_days() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        let offset = FixedOffset::east_opt(3 * 3600).unwrap();
        let local = |day, hour| offset.with_ymd_and_hms(2026, 12, day, hour, 15, 0).unwrap();
        let clock = ClockFormat::TwentyFourHour;
        assert_eq!(
            format_sidebar_thread_date(local(6, 0), today, "ru", clock),
            "00:15"
        );
        assert_eq!(
            format_sidebar_thread_date(local(5, 23), today, "ru", clock),
            "Вчера"
        );
        assert_eq!(
            format_sidebar_thread_date(local(4, 23), today, "ru", clock),
            "04.12.2026"
        );
        assert_eq!(
            format_sidebar_thread_date(local(6, 17), today, "en", clock),
            "17:15"
        );
        assert_eq!(
            format_sidebar_thread_date(local(6, 17), today, "ru", ClockFormat::TwelveHour),
            "5:15 PM"
        );
    }
}
