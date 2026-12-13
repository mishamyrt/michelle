use gpui::{KeyBinding, actions, transparent_black};
use michelle_client::persistence::SidebarProjectGroup;

use crate::ui::{
    ActivationExt, Button, ButtonStyle, IconSize, StyledTypography, TextStyle,
    sidebar::{
        SIDEBAR_HORIZONTAL_PADDING, SIDEBAR_ITEM_GAP, SIDEBAR_ITEM_HEIGHT,
        SIDEBAR_SECTION_HEADER_HEIGHT, SIDEBAR_TOP_PADDING, SidebarDisclosure, SidebarItemProps,
        sidebar_focus_ring, sidebar_item, sidebar_section_header,
    },
};

use super::*;
use appearance::{AppearanceTarget, appearance_item};
use model::*;
use threads::sync_sidebar_list;

mod appearance;
pub(super) mod model;
mod remove_project;
mod threads;

pub(super) struct SidebarUi {
    pub(in crate::app) scope: SidebarScope,
    pub(in crate::app) thread_list: ListState,
    pub(in crate::app) thread_scrollbar: Rc<ScrollbarState>,
    pub(in crate::app) thread_row_cache: RefCell<Vec<SidebarRow>>,
    pub(in crate::app) onboarding_add_project_focus: FocusHandle,
    pub(in crate::app) onboarding_projectless_focus: FocusHandle,

    pub(in crate::app) appearance: Option<appearance::AppearancePicker>,
    pub(in crate::app) rename_row: Option<SidebarRow>,
    pub(in crate::app) remove_project_dialog: Option<remove_project::RemoveProjectDialog>,
    pub(in crate::app) rename_input: Entity<TextInput>,
    pub(in crate::app) group_header_focuses: RefCell<HashMap<SidebarGroup, FocusHandle>>,
    pub(in crate::app) list_state: ListState,
    pub(in crate::app) scrollbar: Rc<ScrollbarState>,
    pub(in crate::app) row_cache: RefCell<Vec<SidebarRow>>,
    pub(in crate::app) drag_preview: Rc<RefCell<Option<sidebar::SidebarDragPreview>>>,
    pub(in crate::app) reorder_animation: RefCell<Option<sidebar::SidebarReorderAnimation>>,
}

actions!(
    michelle_sidebar,
    [
        CancelSidebarRename,
        FocusSidebar,
        FocusSidebarProjects,
        DismissProjectRemoval
    ]
);

const SIDEBAR_RENAME_PARENT_CONTEXT: &str = "SidebarRename";
const SIDEBAR_RENAME_FIELD_CONTEXT: &str = "SidebarRename > TextInput";

/// Sidebar shortcuts, including Escape overrides for navigation and renaming.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", SelectNextTab, Some("SidebarAppearance")),
        KeyBinding::new("shift-tab", SelectPreviousTab, Some("SidebarAppearance")),
        KeyBinding::new("cmd-shift-e", FocusSidebar, None),
        KeyBinding::new("cmd-e", FocusSidebarProjects, None),
        KeyBinding::new("escape", DismissProjectRemoval, Some("RemoveProjectDialog")),
        KeyBinding::new(
            "escape",
            FocusComposer,
            Some("SidebarNavigation && !TextInput"),
        ),
        KeyBinding::new(
            "escape",
            CancelSidebarRename,
            Some(SIDEBAR_RENAME_FIELD_CONTEXT),
        ),
    ]);
}

/// Project scope in the sidebar, including the shared scope for standalone chats.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SidebarGroup {
    Project(Uuid),
    Projectless,
}

impl SidebarGroup {
    fn element_key(self) -> SharedString {
        match self {
            Self::Project(project_id) => format!("project-{project_id}").into(),
            Self::Projectless => "projectless".into(),
        }
    }
}

// Let rows fade into the titlebar without moving the first row at rest.
const SIDEBAR_TOOLBAR_OVERLAP: f32 = 13.0;
const SIDEBAR_MASK_HEIGHT: f32 = 34.0;

/// Height of a session item plus the separation reserved beneath it in the
/// virtualized sidebar list. Keep the gap inside the list row so measured and
/// estimated heights stay identical for off-screen sessions.
const SIDEBAR_SESSION_ROW_GAP: f32 = 1.0;
const SIDEBAR_THREAD_HEIGHT: f32 = 50.0;
const SIDEBAR_GROUP_HEADER_HEIGHT: f32 = SIDEBAR_ITEM_HEIGHT;
const SIDEBAR_COLLECTION_HEADER_HEIGHT: f32 = SIDEBAR_SECTION_HEADER_HEIGHT;
const SIDEBAR_PROJECTS_TOP_PADDING: f32 = 16.0;
const SIDEBAR_PROJECTS_HEADER_HEIGHT: f32 = 24.0;
const SIDEBAR_GROUP_SPACER_HEIGHT: f32 = 16.0;

/// Compact "how long ago" for task pickers: "just now", then one coarse unit —
/// "5m", "3h", "420d". Days are the largest unit so a glance still reads as a
/// count rather than a date.
pub(super) fn format_time_ago(seconds: u64) -> String {
    match seconds {
        0..=59 => tr!("sidebar.just_now"),
        60..=3_599 => tr!("sidebar.minutes_ago", count = seconds / 60),
        3_600..=86_399 => tr!("sidebar.hours_ago", count = seconds / 3_600),
        _ => tr!("sidebar.days_ago", count = seconds / 86_400),
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(super) enum SidebarScope {
    #[default]
    Active,
    Waiting,
    Folder(Uuid),
    Project(SidebarGroup),
}

/// Visible collections in the projects sidebar.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SidebarCollection {
    Group(Uuid),
    Projects,
}

impl SidebarCollection {
    fn for_project(state: &PersistedState, project: Uuid) -> Self {
        state
            .sidebar_group_for_project(project)
            .map_or(Self::Projects, Self::Group)
    }
}

/// One row of the virtualized sidebar session history.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SidebarRow {
    /// Leading space that scrolls away with the history.
    TopSpacer,
    Filter(SidebarScope),
    /// Built-in collection or saved folder.
    Collection(SidebarCollection),
    /// Project or standalone chat scope.
    Header(SidebarGroup),
    /// A started session.
    Session(Uuid),
    /// Spacing between sidebar folders.
    GroupSpacer,
}

impl SidebarRow {
    fn session_id(self) -> Option<Uuid> {
        match self {
            Self::Session(id) => Some(id),
            _ => None,
        }
    }

    fn is_spacer(self) -> bool {
        matches!(
            self,
            Self::TopSpacer | Self::GroupSpacer | Self::Collection(SidebarCollection::Projects)
        )
    }

    pub(super) fn session_key(id: Uuid) -> String {
        format!("session-{id}")
    }
}

#[derive(Clone)]
struct SidebarDrag {
    row: SidebarRow,
    move_to_project: bool,
    label: SharedString,
    michelle: WeakEntity<Michelle>,
    preview: Rc<RefCell<Option<SidebarDragPreview>>>,
}

pub(super) struct SidebarDragPreview {
    row: SidebarRow,
    rows: Rc<Vec<SidebarRow>>,
    offsets: Vec<Pixels>,
    destination: Option<(SidebarCollection, Option<Uuid>)>,
    bounds: Bounds<Pixels>,
    cursor_offset: gpui::Point<Pixels>,
    task_counts: Option<SidebarTaskCounts>,
}

fn sidebar_row_offsets(rows: &[SidebarRow]) -> Vec<Pixels> {
    let mut offsets = Vec::with_capacity(rows.len() + 1);
    offsets.push(Pixels::ZERO);
    for row in rows {
        offsets.push(*offsets.last().unwrap() + sidebar_row_height(*row));
    }
    offsets
}

const SIDEBAR_REORDER_DURATION: Duration = Duration::from_millis(160);

/// Keep layout at the new positions and ease visible rows from their old ones.
pub(super) struct SidebarReorderAnimation {
    offsets: HashMap<SidebarRow, Pixels>,
    dragged: Option<SidebarRow>,
    started: Instant,
    /// Sampled once per sidebar frame so a section's rows move together.
    remaining: f32,
}

impl SidebarReorderAnimation {
    fn remaining_at(&self, now: Instant) -> f32 {
        let progress = now.saturating_duration_since(self.started).as_secs_f32()
            / SIDEBAR_REORDER_DURATION.as_secs_f32();
        1.0 - gpui::ease_out_quint()(progress.clamp(0.0, 1.0))
    }

    fn between(
        old: &[SidebarRow],
        new: &[SidebarRow],
        previous: Option<&Self>,
        dragged: Option<SidebarRow>,
        now: Instant,
    ) -> Option<Self> {
        let dragged = dragged.or_else(|| previous.and_then(|animation| animation.dragged));
        let remaining = previous.map_or(0.0, |animation| animation.remaining_at(now));
        let old_positions = old
            .iter()
            .copied()
            .zip(sidebar_row_offsets(old))
            .filter(|(row, _)| !row.is_spacer())
            .map(|(row, y)| {
                let offset = previous
                    .and_then(|animation| animation.offsets.get(&row))
                    .copied()
                    .unwrap_or(Pixels::ZERO);
                (row, y + offset * remaining)
            })
            .collect::<HashMap<_, _>>();
        let offsets = new
            .iter()
            .copied()
            .zip(sidebar_row_offsets(new))
            .filter_map(|(row, y)| {
                if Some(row) == dragged {
                    return None;
                }
                let offset = *old_positions.get(&row)? - y;
                (offset != Pixels::ZERO).then_some((row, offset))
            })
            .collect::<HashMap<_, _>>();
        (!offsets.is_empty()).then_some(Self {
            offsets,
            dragged,
            started: now,
            remaining: 1.0,
        })
    }
}

impl SidebarDragPreview {
    fn scroll_y(&self, top: ListOffset) -> Pixels {
        self.offsets[top.item_ix.min(self.rows.len())] + top.offset_in_item
    }

    fn move_row(&mut self, y: Pixels) -> bool {
        if matches!(self.row, SidebarRow::Header(SidebarGroup::Project(_))) {
            return self.move_project(y);
        }
        let Some(start) = self.rows.iter().position(|row| *row == self.row) else {
            return false;
        };
        if !matches!(
            self.row,
            SidebarRow::Collection(SidebarCollection::Group(_))
        ) {
            return false;
        }
        let section_end = |rows: &[SidebarRow], start: usize| {
            (start + 1..rows.len())
                .find(|index| {
                    matches!(
                        rows[*index],
                        SidebarRow::Collection(_) | SidebarRow::Header(SidebarGroup::Projectless)
                    )
                })
                .unwrap_or(rows.len())
        };
        let end = section_end(&self.rows, start);
        let hovered = self
            .offsets
            .partition_point(|offset| *offset <= y)
            .saturating_sub(1);
        if hovered >= self.rows.len() || (start..end).contains(&hovered) {
            return false;
        }
        let Some(target) = (0..=hovered)
            .rev()
            .find(|index| matches!(self.rows[*index], SidebarRow::Collection(_)))
        else {
            return false;
        };
        let target_row = self.rows[target];
        if matches!(
            target_row,
            SidebarRow::Collection(SidebarCollection::Projects)
        ) {
            return false;
        }
        let after = y >= self.offsets[target] + sidebar_row_height(target_row) / 2.0;
        if after != (start < target) {
            return false;
        }
        let mut rows = self.rows.as_ref().clone();
        let section = rows.drain(start..end).collect::<Vec<_>>();
        let target = rows.iter().position(|row| *row == target_row).unwrap();
        let insertion = if after {
            section_end(&rows, target)
        } else {
            target
        };
        rows.splice(insertion..insertion, section);
        if rows == *self.rows {
            return false;
        }
        self.offsets = sidebar_row_offsets(&rows);
        self.rows = Rc::new(rows);
        true
    }

    fn move_project(&mut self, y: Pixels) -> bool {
        let source = self.row;
        let SidebarRow::Header(SidebarGroup::Project(_)) = source else {
            return false;
        };
        let Some(start) = self.rows.iter().position(|row| *row == source) else {
            return false;
        };
        let boundary = |row: &SidebarRow| {
            matches!(
                row,
                SidebarRow::Header(_) | SidebarRow::Collection(_) | SidebarRow::GroupSpacer
            )
        };
        let end = (start + 1..self.rows.len())
            .find(|index| boundary(&self.rows[*index]))
            .unwrap_or(self.rows.len());
        let Some((hovered, collection_index)) = self.project_drop_collection_at(y) else {
            return false;
        };
        if (start..end).contains(&hovered) {
            return false;
        }
        let SidebarRow::Collection(collection) = self.rows[collection_index] else {
            unreachable!();
        };
        let current_collection = self.rows[..start].iter().rev().find_map(|row| match row {
            SidebarRow::Collection(id) => Some(*id),
            _ => None,
        });
        let target = (collection_index + 1..=hovered)
            .rev()
            .find(|index| matches!(self.rows[*index], SidebarRow::Header(_)));
        let mut after = false;
        if let Some(target) = target {
            if !matches!(
                self.rows[target],
                SidebarRow::Header(SidebarGroup::Project(_))
            ) {
                return false;
            }
            after = y >= self.offsets[target] + px(SIDEBAR_GROUP_HEADER_HEIGHT / 2.0);
            if current_collection == Some(collection) && after != (start < target) {
                return false;
            }
        }
        let target_row = target.map(|index| self.rows[index]);
        let mut rows = self.rows.as_ref().clone();
        let section = rows.drain(start..end).collect::<Vec<_>>();
        let collection_start = rows
            .iter()
            .position(|row| *row == SidebarRow::Collection(collection))
            .unwrap()
            + 1;
        let collection_end = (collection_start..rows.len())
            .find(|index| {
                matches!(
                    rows[*index],
                    SidebarRow::Collection(_)
                        | SidebarRow::GroupSpacer
                        | SidebarRow::Header(SidebarGroup::Projectless)
                )
            })
            .unwrap_or(rows.len());
        let insertion = if let Some(target) = target_row {
            let index = rows.iter().position(|row| *row == target).unwrap();
            if after {
                (index + 1..collection_end)
                    .find(|index| boundary(&rows[*index]))
                    .unwrap_or(collection_end)
            } else {
                index
            }
        } else {
            collection_start
        };
        let before = rows[insertion..collection_end]
            .iter()
            .find_map(|row| match row {
                SidebarRow::Header(SidebarGroup::Project(id)) => Some(*id),
                _ => None,
            });
        rows.splice(insertion..insertion, section);
        if rows == *self.rows {
            return false;
        }
        self.offsets = sidebar_row_offsets(&rows);
        self.rows = Rc::new(rows);
        self.destination = Some((collection, before));
        true
    }

    fn project_drop_collection_at(&self, y: Pixels) -> Option<(usize, usize)> {
        let hovered = self
            .offsets
            .partition_point(|offset| *offset <= y)
            .checked_sub(1)?;
        let collection = self.rows.get(..=hovered)?.iter().rposition(|row| {
            matches!(
                row,
                SidebarRow::Collection(_) | SidebarRow::Header(SidebarGroup::Projectless)
            )
        })?;
        matches!(self.rows[collection], SidebarRow::Collection(_)).then_some((hovered, collection))
    }

    fn project_drop_destination(
        &self,
        cursor_y: Pixels,
    ) -> Option<(SidebarCollection, Option<Uuid>)> {
        self.project_drop_collection_at(cursor_y)?;
        self.destination
    }
}

fn render_sidebar_task_counts(counts: SidebarTaskCounts, theme: &Theme) -> Div {
    div()
        .ml(px(4.0))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.0))
        .text_style(TextStyle::CAPTION_1)
        .text_color(theme.text_secondary)
        .children(
            [
                (counts.active, None, theme.text),
                (counts.succeeded, Some("checkmark.circle"), theme.success),
                (counts.failed, Some("exclamationmark.circle"), theme.danger),
            ]
            .into_iter()
            .filter(|(count, _, _)| *count > 0)
            .map(|(count, symbol, color)| {
                let indicator = match symbol {
                    Some(symbol) => icon(symbol, 12.0, color).into_any_element(),
                    None => motion::spinner_slow(12.0, color).into_any_element(),
                };
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(indicator)
                    .child(count.to_string())
            }),
        )
}

impl Render for SidebarDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let preview = self.preview.borrow();
        let Some(preview) = preview.as_ref() else {
            return div().into_any_element();
        };
        let row = match self.row {
            SidebarRow::Session(_) => self
                .michelle
                .update(cx, |this, cx| {
                    this.render_sidebar_session_item(self.row, false, false, cx)
                })
                .unwrap_or_else(|_| div().into_any_element()),
            SidebarRow::Collection(id) => self
                .michelle
                .update(cx, |this, cx| {
                    this.render_sidebar_collection(id, window, false, cx)
                })
                .unwrap_or_else(|_| div().into_any_element()),
            SidebarRow::Header(group) => {
                let (symbol, color) = self
                    .michelle
                    .read_with(cx, |this, _| group.icon(&this.state, &theme))
                    .unwrap_or(("cube", theme.text_secondary));
                sidebar_item(
                    "sidebar-project-drag-preview",
                    symbol,
                    self.label.clone(),
                    SidebarItemProps {
                        icon_color: Some(color),
                        disclosure: SidebarDisclosure::Reserved,
                        ..Default::default()
                    },
                    &theme,
                )
                .children(
                    preview
                        .task_counts
                        .map(|counts| render_sidebar_task_counts(counts, &theme)),
                )
                .into_any_element()
            }
            _ => return div().into_any_element(),
        };
        div()
            .w(preview.bounds.size.width)
            .relative()
            .left(preview.bounds.left() - (window.mouse_position().x - preview.cursor_offset.x))
            .child(row)
            .into_any_element()
    }
}

fn sidebar_session_row_index(rows: &[SidebarRow], session_id: Uuid) -> Option<usize> {
    rows.iter()
        .position(|row| row.session_id() == Some(session_id))
}

fn sidebar_navigation_target(rows: &[SidebarRow], current: SidebarRow, key: &str) -> Option<usize> {
    let index = rows.iter().position(|row| *row == current)?;
    let focusable = |index: &usize| !rows[*index].is_spacer();
    match key {
        "up" => (0..index).rev().find(focusable),
        "down" => (index + 1..rows.len()).find(focusable),
        "home" => (0..rows.len()).find(focusable),
        "end" => (0..rows.len()).rev().find(focusable),
        _ => None,
    }
}

fn sidebar_row_height(row: SidebarRow) -> Pixels {
    px(match row {
        SidebarRow::TopSpacer => SIDEBAR_TOP_PADDING + SIDEBAR_TOOLBAR_OVERLAP,
        SidebarRow::Filter(_) => SIDEBAR_ITEM_HEIGHT,
        SidebarRow::Header(_) | SidebarRow::Collection(SidebarCollection::Group(_)) => {
            SIDEBAR_GROUP_HEADER_HEIGHT + SIDEBAR_ITEM_GAP
        }
        SidebarRow::Session(_) => SIDEBAR_THREAD_HEIGHT + SIDEBAR_SESSION_ROW_GAP,
        SidebarRow::Collection(SidebarCollection::Projects) => {
            SIDEBAR_PROJECTS_TOP_PADDING + SIDEBAR_PROJECTS_HEADER_HEIGHT
        }
        SidebarRow::GroupSpacer => SIDEBAR_GROUP_SPACER_HEIGHT,
    })
}

fn sidebar_bottom_aligned_offset(
    rows: &[SidebarRow],
    target: usize,
    viewport_height: Pixels,
    row_height: impl Fn(SidebarRow) -> Pixels,
) -> ListOffset {
    let mut item_ix = target;
    let mut height = row_height(rows[target]);
    while item_ix > 0 && height < viewport_height {
        item_ix -= 1;
        height += row_height(rows[item_ix]);
    }
    if item_ix == 0 && rows[0].session_id().is_some() {
        height += px(threads::THREAD_TOP_PADDING);
    }
    ListOffset {
        item_ix,
        offset_in_item: (height - viewport_height).max(Pixels::ZERO),
    }
}

fn sidebar_top_inset(rows: &[SidebarRow]) -> Pixels {
    if rows.first() == Some(&SidebarRow::TopSpacer) {
        px(SIDEBAR_MASK_HEIGHT)
    } else {
        px(scrollbar::EDGE_FADE_HEIGHT)
    }
}

fn sidebar_top_aligned_offset(
    rows: &[SidebarRow],
    index: usize,
    row_height: impl Fn(SidebarRow) -> Pixels,
) -> ListOffset {
    // Leave the focused row or rename field fully below the fade.
    sidebar_bottom_aligned_offset(
        rows,
        index,
        sidebar_top_inset(rows) + row_height(rows[index]),
        row_height,
    )
}

fn reveal_sidebar_list_row(
    list: &ListState,
    rows: &[SidebarRow],
    index: usize,
    row_height: impl Fn(SidebarRow) -> Pixels,
) {
    let viewport = list.viewport_bounds();
    if viewport.size.height <= Pixels::ZERO {
        return;
    }
    if let Some(item) = list.bounds_for_item(index) {
        if item.top() < viewport.top() + sidebar_top_inset(rows) {
            list.scroll_to(sidebar_top_aligned_offset(rows, index, row_height));
        } else if item.bottom() > viewport.bottom() {
            list.scroll_to_reveal_item(index);
        }
    } else if index <= list.logical_scroll_top().item_ix {
        list.scroll_to(sidebar_top_aligned_offset(rows, index, row_height));
    } else {
        // Off-screen rows have not necessarily been measured yet. Their
        // sidebar heights are fixed, so align a lower target to the viewport
        // bottom just like scrollIntoView({ block: "nearest" }).
        list.scroll_to(sidebar_bottom_aligned_offset(
            rows,
            index,
            viewport.size.height,
            row_height,
        ));
    }
}

impl Michelle {
    fn commit_sidebar_drag(&mut self, drag: &SidebarDrag, window: &Window, cx: &mut Context<Self>) {
        let preview = drag.preview.borrow();
        let Some(preview) = preview.as_ref() else {
            return;
        };
        let list = &self.sidebar_ui.list_state;
        let cursor_y = window.mouse_position().y - list.viewport_bounds().top()
            + preview.scroll_y(list.logical_scroll_top());
        self.apply_sidebar_drop(preview, cursor_y, cx);
    }

    pub(super) fn commit_sidebar_rename(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.sidebar_ui.rename_row.take() else {
            return;
        };
        let name = self.sidebar_ui.rename_input.read(cx).content().to_owned();
        match row {
            SidebarRow::Session(id) => self.rename_sidebar_session(id, &name, cx),
            SidebarRow::Collection(SidebarCollection::Group(id)) => {
                self.rename_sidebar_collection(id, &name, cx);
            }
            SidebarRow::Header(SidebarGroup::Project(id)) => {
                if self.state.rename_project_for_display(id, &name)
                    && let Err(error) = self.store.save_app_files(&self.state)
                {
                    self.show_toast(tr!("errors.save_local_state", error = error.to_string()));
                }
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Michelle {
    pub(super) fn focus_sidebar_action(
        &mut self,
        _: &FocusSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_sidebar_rename(cx);
        self.set_sidebar_visible(true, cx);
        self.focus_sidebar_threads(self.sidebar_ui.scope, window, cx);
    }

    pub(super) fn focus_sidebar_projects_action(
        &mut self,
        _: &FocusSidebarProjects,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_sidebar_rename(cx);
        self.set_sidebar_visible(true, cx);
        if let Some(project) = self.selected_project()
            && !sidebar_project_is_projectless(
                project,
                self.shell_model.projectless_root.as_deref(),
            )
            && !self.state.sidebar_hidden_projects.contains(&project.id)
        {
            let id = project.id;
            let collection = SidebarCollection::for_project(&self.state, id);
            self.set_sidebar_collection_collapsed(collection, false, cx);
            self.focus_sidebar_row(SidebarRow::Header(SidebarGroup::Project(id)), window, cx);
            return;
        }

        let rows = self.sidebar_rows_cached();
        let fallback = rows
            .iter()
            .copied()
            .find(|row| matches!(row, SidebarRow::Header(SidebarGroup::Project(_))))
            .or_else(|| {
                rows.iter()
                    .copied()
                    .find(|row| matches!(row, SidebarRow::Collection(_)))
            })
            .unwrap_or(SidebarScope::Active.row());
        self.focus_sidebar_row(fallback, window, cx);
    }

    fn focus_sidebar_scope(&self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.sidebar_ui.scope.row();
        let rows = self.sidebar_rows_cached();
        let target = if rows.contains(&row) {
            row
        } else if let SidebarRow::Header(SidebarGroup::Project(id)) = row
            && rows.contains(&SidebarRow::Collection(SidebarCollection::for_project(
                &self.state,
                id,
            )))
        {
            SidebarRow::Collection(SidebarCollection::for_project(&self.state, id))
        } else {
            SidebarScope::Active.row()
        };
        self.focus_sidebar_row(target, window, cx);
    }

    fn sidebar_rows_for(&self, row: SidebarRow) -> Rc<Vec<SidebarRow>> {
        if row.session_id().is_some() {
            self.sidebar_thread_rows_cached()
        } else {
            self.sidebar_rows_cached()
        }
    }

    fn focus_sidebar_row(&self, row: SidebarRow, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.sidebar_rows_for(row);
        let Some(index) = rows.iter().position(|candidate| *candidate == row) else {
            return;
        };
        let focus = match row {
            SidebarRow::Filter(scope) => self
                .menu_handle(scope.key(), cx)
                .trigger_focus_handle()
                .clone(),
            SidebarRow::Collection(collection) => self
                .menu_handle(format!("project-collection-{collection:?}"), cx)
                .trigger_focus_handle()
                .clone(),
            SidebarRow::Header(group) => self
                .sidebar_ui
                .group_header_focuses
                .borrow_mut()
                .entry(group)
                .or_insert_with(|| cx.focus_handle())
                .clone(),
            SidebarRow::Session(id) => self
                .menu_handle(SidebarRow::session_key(id), cx)
                .trigger_focus_handle()
                .clone(),
            SidebarRow::TopSpacer | SidebarRow::GroupSpacer => return,
        };
        let list = if row.session_id().is_some() {
            self.sync_sidebar_thread_rows(&rows);
            &self.sidebar_ui.thread_list
        } else {
            self.sync_sidebar_rows(&rows);
            &self.sidebar_ui.list_state
        };
        let row_height = |row: SidebarRow| {
            if row.session_id().is_some() {
                self.sidebar_ui.scope.thread_list_row_height()
            } else {
                sidebar_row_height(row)
            }
        };
        if list.viewport_bounds().size.height <= Pixels::ZERO {
            list.scroll_to(sidebar_top_aligned_offset(&rows, index, row_height));
        } else {
            reveal_sidebar_list_row(list, &rows, index, row_height);
        }
        // Virtualized rows must be painted before their focus joins the dispatch tree.
        window.on_next_frame(move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    fn sidebar_navigation_key_down(
        &mut self,
        row: SidebarRow,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        if matches!(
            row,
            SidebarRow::Header(SidebarGroup::Project(_))
                | SidebarRow::Collection(SidebarCollection::Group(_))
        ) && self.sidebar_ui.rename_row.is_none()
            && event.keystroke.modifiers.alt
            && event.keystroke.modifiers.shift
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && matches!(key, "up" | "down")
        {
            let rows = self.sidebar_rows_for(row);
            let siblings = sidebar_reorder_siblings(&rows, row);
            let target = siblings
                .iter()
                .position(|candidate| *candidate == row)
                .and_then(|index| {
                    if key == "up" {
                        index.checked_sub(1)
                    } else {
                        index.checked_add(1)
                    }
                })
                .and_then(|index| siblings.get(index))
                .copied();
            if let Some(target) = target {
                self.reorder_sidebar_row(row, target, cx);
                self.focus_sidebar_row(row, window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        if self.sidebar_ui.rename_row.is_some()
            || event.keystroke.modifiers.modified()
            || !matches!(key, "up" | "down" | "home" | "end")
        {
            return false;
        }
        let rows = self.sidebar_rows_for(row);
        if let Some(index) = sidebar_navigation_target(&rows, row, key) {
            self.focus_sidebar_row(rows[index], window, cx);
        }
        cx.stop_propagation();
        true
    }

    fn sidebar_menu_items(&self, weak: WeakEntity<Self>) -> Vec<MenuItem> {
        vec![
            MenuItem::new(tr!("project.new_project"), move |_, cx| {
                let _ = weak.update(cx, |this, cx| this.add_project(cx));
            })
            .icon("folder.badge.plus"),
        ]
    }

    pub(super) fn render_sidebar(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        let rows = self.sidebar_rows_cached();
        let rows = if cx.has_active_drag() {
            self.sidebar_ui
                .drag_preview
                .borrow()
                .as_ref()
                .filter(|preview| preview.row.session_id().is_none())
                .map(|preview| preview.rows.clone())
                .unwrap_or(rows)
        } else {
            rows
        };
        let now = Instant::now();
        if cx.reduce_motion() {
            self.sidebar_ui.reorder_animation.borrow_mut().take();
        } else if self.sidebar_ui.reorder_animation.borrow().is_some()
            && self.sidebar_ui.row_cache.borrow().as_slice() != rows.as_slice()
        {
            // A cancelled drag returns to the persisted order from the current
            // visible positions, including an unfinished slide.
            self.animate_sidebar_reorder(&rows, None, now);
        }
        {
            let mut animation = self.sidebar_ui.reorder_animation.borrow_mut();
            if let Some(slide) = animation.as_mut() {
                slide.remaining = slide.remaining_at(now);
                if slide.remaining > 0.0 {
                    motion::pulse_lease(window.current_view(), cx);
                } else {
                    animation.take();
                }
            }
        }
        self.sync_sidebar_rows(&rows);
        let entity = cx.entity().downgrade();
        let history = div()
            .id("sidebar-scroll")
            .mt(px(TOOLBAR_HEIGHT - SIDEBAR_TOOLBAR_OVERLAP))
            .flex_1()
            .min_h_0()
            .relative()
            .on_drag_move::<SidebarDrag>(cx.listener(|this, event, _, cx| {
                this.preview_sidebar_reorder(event, cx);
            }))
            .can_drop(|value, _, _| Self::can_reorder_sidebar_drag(value))
            .on_drop(cx.listener(|this, drag: &SidebarDrag, window, cx| {
                this.commit_sidebar_drag(drag, window, cx);
            }))
            .child(
                list(
                    self.sidebar_ui.list_state.clone(),
                    move |index, window, cx| {
                        div()
                            .w_full()
                            .px(px(SIDEBAR_HORIZONTAL_PADDING))
                            .children(entity.upgrade().map(|entity| {
                                entity.update(cx, |this, cx| {
                                    this.sidebar_row(index, &rows, window, cx)
                                })
                            }))
                            .into_any_element()
                    },
                )
                .size_full(),
            )
            .child(scrollbar::top_alpha_mask(
                self.sidebar_ui.list_state.clone(),
                px(SIDEBAR_MASK_HEIGHT),
            ))
            .child(
                scrollbar::vertical(&self.sidebar_ui.list_state, &self.sidebar_ui.scrollbar)
                    .top(px(SIDEBAR_TOOLBAR_OVERLAP))
                    .bottom_0()
                    .h_auto(),
            );
        let menu = self.menu_handle("sidebar-background", cx);
        let keyboard_menu = menu.clone();
        let weak = cx.entity().downgrade();
        let sidebar = div()
            .id("sidebar")
            .track_focus(menu.trigger_focus_handle())
            .tab_index(0)
            .tab_group()
            .tab_stop(true)
            .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent).inset()]))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if keyboard_menu.trigger_focus_handle().is_focused(window)
                    && ((event.keystroke.key == "f10" && event.keystroke.modifiers.shift)
                        || (event.keystroke.key == "enter" && event.keystroke.modifiers.control))
                {
                    keyboard_menu.open_context_menu(window, cx);
                    cx.stop_propagation();
                }
            })
            .w(px(self.sidebar_column_width(
                PanelResizeTarget::SidebarNavigation,
                width,
            )))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(transparent_black())
            .child(history)
            .child(
                self.render_toolbar_sidebar(crate::platform::ToolbarControl::Sidebar, window, cx)
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full(),
            );
        let navigation = context_menu(sidebar, "sidebar-background-menu", &menu, move |cx| {
            weak.upgrade()
                .map(|entity| entity.read(cx).sidebar_menu_items(weak.clone()))
                .unwrap_or_default()
        });
        div()
            .size_full()
            .flex()
            .key_context("SidebarNavigation")
            .on_action(cx.listener(|this, action: &FocusComposer, window, cx| {
                if !cx.stop_active_drag(window) {
                    this.focus_composer_action(action, window, cx);
                }
            }))
            .child(navigation)
            .child(self.render_sidebar_threads(window, cx))
            .into_any_element()
    }

    fn can_reorder_sidebar_drag(value: &dyn std::any::Any) -> bool {
        value
            .downcast_ref::<SidebarDrag>()
            .is_some_and(|drag| drag.row.session_id().is_none() && drag.preview.borrow().is_some())
    }

    fn can_drop_on_sidebar_project(value: &dyn std::any::Any, group: SidebarGroup) -> bool {
        value
            .downcast_ref::<SidebarDrag>()
            .is_some_and(|drag| drag.move_to_project)
            || (group != SidebarGroup::Projectless && Self::can_reorder_sidebar_drag(value))
    }

    fn preview_sidebar_reorder(
        &self,
        event: &gpui::DragMoveEvent<SidebarDrag>,
        cx: &mut Context<Self>,
    ) {
        let drag = event.drag(cx);
        if !Self::can_reorder_sidebar_drag(drag) || !event.bounds.contains(&event.event.position) {
            return;
        }
        let mut preview = drag.preview.borrow_mut();
        let Some(preview) = preview.as_mut() else {
            return;
        };
        let list = &self.sidebar_ui.list_state;
        let scroll_y = preview.scroll_y(list.logical_scroll_top());
        let y = event.event.position.y - event.bounds.top() + scroll_y - preview.cursor_offset.y
            + preview.bounds.size.height / 2.0;
        if preview.move_row(y) {
            if !cx.reduce_motion() {
                self.animate_sidebar_reorder(&preview.rows, Some(drag.row), Instant::now());
            }
            self.sync_sidebar_rows(&preview.rows);
            let item_ix = preview
                .offsets
                .partition_point(|offset| *offset <= scroll_y)
                .saturating_sub(1)
                .min(preview.rows.len());
            list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: scroll_y - preview.offsets[item_ix],
            });
        }
    }

    /// Keep a newly selected task visible without disturbing the sidebar when
    /// its row is already fully inside the viewport.
    pub(super) fn reveal_sidebar_session(&self, session_id: Uuid) {
        let rows = self.sidebar_thread_rows_cached();
        self.sync_sidebar_thread_rows(&rows);
        if let Some(index) = sidebar_session_row_index(&rows, session_id) {
            reveal_sidebar_list_row(&self.sidebar_ui.thread_list, &rows, index, |_| {
                self.sidebar_ui.scope.thread_list_row_height()
            });
        }
    }

    fn animate_sidebar_reorder(
        &self,
        rows: &[SidebarRow],
        dragged: Option<SidebarRow>,
        now: Instant,
    ) {
        let mut animation = self.sidebar_ui.reorder_animation.borrow_mut();
        *animation = SidebarReorderAnimation::between(
            &self.sidebar_ui.row_cache.borrow(),
            rows,
            animation.as_ref(),
            dragged,
            now,
        );
    }

    /// Sync the folder list while preserving its scroll anchor.
    fn sync_sidebar_rows(&self, rows: &[SidebarRow]) {
        sync_sidebar_list(
            &self.sidebar_ui.list_state,
            &self.sidebar_ui.row_cache,
            rows,
            px(SIDEBAR_ITEM_HEIGHT),
        );
    }

    fn sidebar_row(
        &self,
        index: usize,
        rows: &[SidebarRow],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = rows.get(index) else {
            return div().into_any_element();
        };
        let dragged = cx.has_active_drag()
            && self
                .sidebar_ui
                .drag_preview
                .borrow()
                .as_ref()
                .is_some_and(|preview| preview.row == *row);
        let element = match *row {
            SidebarRow::Filter(scope) => self.render_sidebar_filter(scope, cx).into_any_element(),
            SidebarRow::TopSpacer => div()
                .w_full()
                .h(sidebar_row_height(*row))
                .into_any_element(),
            SidebarRow::Collection(id @ SidebarCollection::Group(_)) => div()
                .w_full()
                .pb(px(SIDEBAR_ITEM_GAP))
                .child(self.render_sidebar_collection(id, window, true, cx))
                .into_any_element(),
            SidebarRow::Collection(id @ SidebarCollection::Projects) => div()
                .w_full()
                .pt(px(SIDEBAR_PROJECTS_TOP_PADDING))
                .child(self.render_sidebar_collection(id, window, true, cx))
                .into_any_element(),
            SidebarRow::Header(group) => self
                .render_sidebar_group_header(group, cx)
                .into_any_element(),
            SidebarRow::Session(id) => {
                let pending = self
                    .sessions
                    .activation
                    .pending
                    .map(|pending| pending.session_id);
                let is_selected =
                    |id| sidebar_session_selected(self.state.selected_session, pending, id);
                let show_separator = !is_selected(id)
                    && rows
                        .get(index + 1)
                        .and_then(|next| next.session_id())
                        .is_some_and(|next| !is_selected(next));
                self.render_sidebar_session_item(*row, true, show_separator, cx)
            }
            SidebarRow::GroupSpacer => div()
                .w_full()
                .h(px(SIDEBAR_GROUP_SPACER_HEIGHT))
                .into_any_element(),
        };
        let offset = self
            .sidebar_ui
            .reorder_animation
            .borrow()
            .as_ref()
            .and_then(|animation| {
                animation
                    .offsets
                    .get(row)
                    .map(|offset| *offset * animation.remaining)
            })
            .unwrap_or(Pixels::ZERO);
        if dragged || offset != Pixels::ZERO {
            // List rows are layout roots; apply the relative inset to a child
            // so the row keeps its measured height at the destination.
            div()
                .w_full()
                .child(
                    div()
                        .w_full()
                        .relative()
                        .top(offset)
                        .when(dragged, |row| row.opacity(0.0))
                        .child(element),
                )
                .into_any_element()
        } else {
            element
        }
    }

    fn sidebar_header_task_counts(
        &self,
        row: SidebarRow,
        visible: bool,
    ) -> Option<SidebarTaskCounts> {
        if !visible {
            return None;
        }
        self.sidebar_model
            .header_task_counts
            .borrow()
            .get(&row)
            .copied()
    }

    fn render_sidebar_group_header(&self, group: SidebarGroup, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let scope = SidebarScope::Project(group);
        let row = SidebarRow::Header(group);
        let renaming = self.sidebar_ui.rename_row == Some(row);

        let group_key = group.element_key();
        let header_focus = self
            .sidebar_ui
            .group_header_focuses
            .borrow_mut()
            .entry(group)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        let label = scope.label(self);
        let collection = match group {
            SidebarGroup::Project(id) => SidebarCollection::for_project(&self.state, id),
            SidebarGroup::Projectless => SidebarCollection::Projects,
        };
        let nested = matches!(collection, SidebarCollection::Group(_));
        let title = if renaming {
            self.sidebar_inline_rename_field(cx).into_any_element()
        } else {
            label.clone().into_any_element()
        };
        let (symbol, color) = group.icon(&self.state, &theme);
        let header = sidebar_item(
            SharedString::from(format!("sidebar-group-toggle-{group_key}")),
            symbol,
            title,
            SidebarItemProps {
                selected: self.sidebar_ui.scope == scope,
                icon_color: Some(color),
                depth: usize::from(nested),
                icon_size: if nested {
                    IconSize::Small
                } else {
                    IconSize::Regular
                },
                disclosure: SidebarDisclosure::Reserved,
                ..Default::default()
            },
            &theme,
        );
        if renaming {
            return div()
                .w_full()
                .pb(px(SIDEBAR_ITEM_GAP))
                .child(header)
                .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                    if this.sidebar_ui.rename_row == Some(row) {
                        this.commit_sidebar_rename(cx);
                    }
                }));
        }
        let header = header
            .track_focus(&header_focus)
            .tab_index(0)
            .tab_group()
            .tab_stop(true)
            .relative()
            .rounded(px(8.0))
            .cursor_default()
            .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent)]))
            .children(
                self.sidebar_header_task_counts(row, true)
                    .map(|counts| render_sidebar_task_counts(counts, &theme)),
            )
            .on_click(cx.listener(
                move |this, event: &gpui::ClickEvent, window, cx| match event {
                    gpui::ClickEvent::Keyboard(event)
                        if event.button == gpui::KeyboardButton::Space =>
                    {
                        this.focus_sidebar_threads(scope, window, cx);
                    }
                    gpui::ClickEvent::Keyboard(event)
                        if event.button == gpui::KeyboardButton::Enter
                            && matches!(group, SidebarGroup::Project(_)) =>
                    {
                        this.begin_sidebar_rename(row, window, cx);
                    }
                    _ => this.set_sidebar_scope(scope, cx),
                },
            ))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.sidebar_scope_key_down(scope, event, window, cx);
            }))
            .can_drop(move |value, _, _| Self::can_drop_on_sidebar_project(value, group))
            .on_drop(cx.listener(move |this, drag: &SidebarDrag, window, cx| {
                if let Some(id) = drag.row.session_id() {
                    let target = match group {
                        SidebarGroup::Project(id) => Some(id),
                        SidebarGroup::Projectless => None,
                    };
                    this.move_sidebar_session(id, target, cx);
                } else if group != SidebarGroup::Projectless {
                    // GPUI consumes a matching drop before evaluating can_drop.
                    this.commit_sidebar_drag(drag, window, cx);
                }
            }));

        let header = self.sidebar_reorderable_row(header, row, label.into(), false, cx);
        let menu = self.menu_handle(format!("sidebar-{group_key}"), cx);
        let keyboard_menu = menu.clone();
        let weak = cx.entity().downgrade();
        let anchor = menu.clone();
        let header = context_menu(
            header.capture_key_down(move |event, window, cx| {
                if (event.keystroke.key == "f10" && event.keystroke.modifiers.shift)
                    || (event.keystroke.key == "enter" && event.keystroke.modifiers.control)
                {
                    keyboard_menu.open_context_menu(window, cx);
                    cx.stop_propagation();
                }
            }),
            format!("sidebar-group-menu-{group_key}"),
            &menu,
            move |cx| {
                weak.upgrade()
                    .map(|michelle| {
                        michelle.read(cx).sidebar_group_menu_items(
                            group,
                            weak.clone(),
                            anchor.trigger_bounds(),
                        )
                    })
                    .unwrap_or_default()
            },
        );
        div().w_full().pb(px(SIDEBAR_ITEM_GAP)).child(header)
    }

    fn sidebar_group_menu_items(
        &self,
        group: SidebarGroup,
        weak: WeakEntity<Self>,
        bounds: Option<Bounds<Pixels>>,
    ) -> Vec<MenuItem> {
        let new_task_weak = weak.clone();
        let mut items = vec![
            MenuItem::new(tr!("menu.new_task"), move |window, cx| {
                let _ = new_task_weak.update(cx, |this, cx| {
                    this.open_new_task_for_sidebar_group(group, window, cx);
                });
            })
            .icon("square.and.pencil"),
        ];
        let SidebarGroup::Project(project) = group else {
            return items;
        };
        let rename = weak.clone();
        items.push(MenuItem::new(tr!("common.rename"), move |window, cx| {
            let _ = rename.update(cx, |this, cx| {
                this.begin_sidebar_rename(SidebarRow::Header(group), window, cx);
            });
        }));
        items.push(appearance_item(
            weak.clone(),
            AppearanceTarget::Project(project),
            bounds,
        ));
        let remove = weak;
        items.push(MenuItem::Separator);
        items.push(MenuItem::new(tr!("common.remove"), move |window, cx| {
            let _ = remove.update(cx, |this, cx| {
                this.open_remove_project_dialog(project, window, cx);
            });
        }));
        items
    }

    fn render_sidebar_collection(
        &self,
        collection: SidebarCollection,
        _window: &Window,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        if collection == SidebarCollection::Projects {
            let menu = self.menu_handle(format!("project-collection-{collection:?}"), cx);
            let keyboard_menu = menu.clone();
            let heading = sidebar_section_header(tr!("sidebar.projects"), &theme)
                .id("sidebar-projects-heading")
                .h(px(SIDEBAR_PROJECTS_HEADER_HEIGHT))
                .pl(px(4.0))
                .track_focus(menu.trigger_focus_handle())
                .tab_index(0)
                .tab_stop(true)
                .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent)]))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if this.sidebar_navigation_key_down(
                        SidebarRow::Collection(SidebarCollection::Projects),
                        event,
                        window,
                        cx,
                    ) {
                        return;
                    }
                    let stroke = &event.keystroke;
                    if (stroke.key == "f10" && stroke.modifiers.shift)
                        || (stroke.key == "enter" && stroke.modifiers.control)
                    {
                        keyboard_menu.open_context_menu(window, cx);
                        cx.stop_propagation();
                    }
                }));
            let weak = cx.entity().downgrade();
            return context_menu(heading, "sidebar-projects-menu", &menu, move |_| {
                let weak = weak.clone();
                vec![
                    MenuItem::new(tr!("sidebar.create_folder"), move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.commit_sidebar_rename(cx);
                            if let Some(id) = this
                                .state
                                .create_sidebar_project_group(&tr!("sidebar.new_folder"))
                            {
                                this.save_sidebar_presentation(cx);
                                this.begin_sidebar_rename(
                                    SidebarRow::Collection(SidebarCollection::Group(id)),
                                    window,
                                    cx,
                                );
                            }
                        });
                    })
                    .icon("folder.badge.plus"),
                ]
            });
        }
        let SidebarCollection::Group(id) = collection else {
            unreachable!()
        };
        let Some(group) = self
            .state
            .sidebar_project_groups
            .iter()
            .find(|group| group.id == id)
        else {
            return div().into_any_element();
        };
        let label = group.name.clone();
        let collapsed = group.collapsed;

        let menu = self.menu_handle(format!("project-collection-{collection:?}"), cx);
        let keyboard_menu = menu.clone();
        let group_name = SharedString::from(format!("project-collection-header-{collection:?}"));
        let row = SidebarRow::Collection(collection);
        let renaming = interactive && self.sidebar_ui.rename_row == Some(row);
        let title = if renaming {
            self.sidebar_inline_rename_field(cx).into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(label.clone())
                .into_any_element()
        };
        let header = sidebar_item(
            group_name,
            "folder.fill",
            title,
            SidebarItemProps {
                icon_color: Some(
                    theme.sidebar_icon_color(
                        self.state
                            .sidebar_folder_colors
                            .get(&id)
                            .map_or("gray", String::as_str),
                    ),
                ),
                selected: interactive && self.sidebar_ui.scope == SidebarScope::Folder(id),
                disclosure: if collapsed {
                    SidebarDisclosure::Collapsed
                } else {
                    SidebarDisclosure::Expanded
                },
                ..Default::default()
            },
            &theme,
        )
        .pr(px(6.0))
        .relative()
        .rounded(px(7.0))
        .cursor_default()
        .children(
            self.sidebar_header_task_counts(SidebarRow::Collection(collection), collapsed)
                .map(|counts| render_sidebar_task_counts(counts, &theme)),
        )
        .when(interactive && !renaming, |header| {
            header.child(
                div()
                    .id("folder-disclosure")
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(16.0))
                    .h_full()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_sidebar_collection_collapsed(collection, !collapsed, cx);
                        cx.stop_propagation();
                    })),
            )
        })
        .when(interactive && !renaming, |header| {
            header
                .track_focus(menu.trigger_focus_handle())
                .tab_index(0)
                .tab_group()
                .tab_stop(true)
                .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent)]))
                // GPUI emits a click on Enter/Space release; handle activation only here.
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_sidebar_scope(SidebarScope::Folder(id), cx);
                    cx.stop_propagation();
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if this.sidebar_navigation_key_down(
                        SidebarRow::Collection(collection),
                        event,
                        window,
                        cx,
                    ) {
                        return;
                    }
                    let key = event.keystroke.key.as_str();
                    if (key == "f10" && event.keystroke.modifiers.shift)
                        || (key == "enter" && event.keystroke.modifiers.control)
                    {
                        keyboard_menu.open_context_menu(window, cx);
                        cx.stop_propagation();
                    } else if key == "f2" {
                        this.begin_sidebar_rename(row, window, cx);
                        cx.stop_propagation();
                    } else if key == "left" || key == "right" {
                        this.set_sidebar_collection_collapsed(collection, key == "left", cx);
                        cx.stop_propagation();
                    }
                }))
        })
        .when(renaming, |header| {
            header.on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                if this.sidebar_ui.rename_row == Some(row) {
                    this.commit_sidebar_rename(cx);
                }
            }))
        });
        if !interactive {
            return div().w_full().child(header).into_any_element();
        }
        let header = if renaming {
            header
        } else {
            self.sidebar_reorderable_row(
                header,
                SidebarRow::Collection(collection),
                label.into(),
                false,
                cx,
            )
        };
        let weak = cx.entity().downgrade();
        let anchor = menu.clone();
        context_menu(
            div().w_full().child(header),
            format!("project-collection-menu-{collection:?}"),
            &menu,
            move |_| {
                let new_project = weak.clone();
                let rename = weak.clone();
                let remove = weak.clone();
                vec![
                    MenuItem::new(tr!("project.new_project"), move |_, cx| {
                        let _ = new_project.update(cx, |this, cx| {
                            this.add_project_to_sidebar_group(Some(id), cx);
                        });
                    })
                    .icon("folder.badge.plus"),
                    MenuItem::new(tr!("common.rename"), move |window, cx| {
                        let _ = rename
                            .update(cx, |this, cx| this.begin_sidebar_rename(row, window, cx));
                    }),
                    appearance_item(
                        weak.clone(),
                        AppearanceTarget::Folder(id),
                        anchor.trigger_bounds(),
                    ),
                    MenuItem::new(tr!("common.remove"), move |window, cx| {
                        let _ = remove.update(cx, |this, cx| {
                            if this.remove_sidebar_collection(id, cx) {
                                this.focus_sidebar_row(
                                    SidebarRow::Collection(SidebarCollection::Projects),
                                    window,
                                    cx,
                                );
                            }
                        });
                    }),
                ]
            },
        )
    }

    fn sidebar_inline_rename_field(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        div()
            .key_context(SIDEBAR_RENAME_PARENT_CONTEXT)
            .on_action(cx.listener(|this, _: &CancelSidebarRename, window, cx| {
                this.cancel_sidebar_rename(window, cx);
            }))
            .flex_1()
            .min_w_0()
            .border_1()
            .border_color(transparent_black())
            .shadow(vec![sidebar_focus_ring(theme.accent)])
            .line_height(px(SIDEBAR_COLLECTION_HEADER_HEIGHT - 2.0))
            .rounded(px(4.0))
            .bg(theme.background_inset)
            .child(self.sidebar_ui.rename_input.clone())
    }

    fn begin_sidebar_rename(
        &mut self,
        row: SidebarRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_sidebar_rename(cx);
        let name = match row {
            SidebarRow::Session(id) => self
                .state
                .sessions
                .iter()
                .find(|session| session.id == id)
                .map(localized_session_title),
            SidebarRow::Collection(SidebarCollection::Group(id)) => self
                .state
                .sidebar_project_groups
                .iter()
                .find(|group| group.id == id)
                .map(|group| group.name.clone()),
            SidebarRow::Header(SidebarGroup::Project(id)) => self
                .state
                .projects
                .iter()
                .find(|project| project.id == id)
                .map(|project| self.state.project_name(project).to_owned()),
            _ => None,
        };
        let Some(name) = name else {
            return;
        };
        self.sidebar_ui.rename_row = Some(row);
        self.sidebar_ui.rename_input.update(cx, |input, cx| {
            input.set_content(name, cx);
            input.select_all_text(cx);
        });
        if matches!(row, SidebarRow::Collection(_)) {
            let rows = self.sidebar_rows_cached();
            self.sync_sidebar_rows(&rows);
            if let Some(index) = rows.iter().position(|candidate| *candidate == row) {
                reveal_sidebar_list_row(
                    &self.sidebar_ui.list_state,
                    &rows,
                    index,
                    sidebar_row_height,
                );
            }
        }
        let focus = self.sidebar_ui.rename_input.read(cx).focus();
        window.on_next_frame(move |window, cx| window.focus(&focus, cx));
        cx.notify();
    }

    fn open_new_task_for_sidebar_group(
        &mut self,
        group: SidebarGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_sidebar_scope(SidebarScope::Project(group), cx);
        match group {
            SidebarGroup::Project(project_id) => self.select_project(project_id, cx),
            SidebarGroup::Projectless => self.create_projectless_session(cx),
        }
        let focus = self.composer_focus(cx);
        window.focus(&focus, cx);
    }

    fn sidebar_reorderable_row<
        E: Styled + StatefulInteractiveElement + ParentElement + IntoElement,
    >(
        &self,
        element: E,
        row: SidebarRow,
        label: SharedString,
        move_to_project: bool,
        cx: &mut Context<Self>,
    ) -> E {
        element.when(
            matches!(
                row,
                SidebarRow::Collection(SidebarCollection::Group(_))
                    | SidebarRow::Header(SidebarGroup::Project(_))
            ) || move_to_project,
            |element| {
                let rows = if row.session_id().is_some() {
                    self.sidebar_model.threads.borrow().rows.clone()
                } else {
                    self.sidebar_model.rows_snapshot.borrow().clone()
                };
                let michelle = cx.entity().downgrade();
                let row_bounds = Rc::new(Cell::new(Bounds::default()));
                let drag_bounds = row_bounds.clone();
                element
                    .relative()
                    .on_drag(
                        SidebarDrag {
                            row,
                            move_to_project,
                            label,
                            michelle: michelle.clone(),
                            preview: Rc::default(),
                        },
                        move |drag, offset, window, cx| {
                            let _ = michelle.update(cx, |this, cx| {
                                let collapsed = match row {
                                    SidebarRow::Collection(SidebarCollection::Group(id)) => this
                                        .state
                                        .sidebar_project_groups
                                        .iter()
                                        .find(|group| group.id == id)
                                        .is_some_and(|group| group.collapsed),
                                    _ => false,
                                };
                                *drag.preview.borrow_mut() = Some(SidebarDragPreview {
                                    row,
                                    rows: rows.clone(),
                                    offsets: sidebar_row_offsets(&rows),
                                    destination: None,
                                    bounds: drag_bounds.get(),
                                    cursor_offset: offset,
                                    task_counts: this.sidebar_header_task_counts(
                                        row,
                                        collapsed || matches!(row, SidebarRow::Header(_)),
                                    ),
                                });
                                this.sidebar_ui.drag_preview = drag.preview.clone();
                                this.focus_sidebar_row(row, window, cx);
                            });
                            cx.new(|cx| {
                                cx.on_release(|drag: &mut SidebarDrag, _| {
                                    drag.preview.borrow_mut().take();
                                })
                                .detach();
                                drag.clone()
                            })
                        },
                    )
                    .child(
                        canvas(move |bounds, _, _| row_bounds.set(bounds), |_, _, _, _| ())
                            .absolute()
                            .inset_0(),
                    )
            },
        )
    }

    pub(super) fn finish_sidebar_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.sidebar_ui.rename_row {
            self.commit_sidebar_rename(cx);
            self.focus_sidebar_row(row, window, cx);
        }
    }

    fn cancel_sidebar_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.sidebar_ui.rename_row.take() {
            self.focus_sidebar_row(row, window, cx);
        }
    }

    // ── Empty states ───────────────────────────────────────────────────────

    pub(super) fn render_empty_state(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        if self.selected_project().is_none() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px_8()
                .pb(px(46.0))
                .child(icon("sparkles", 24.0, theme.accent))
                .child(
                    div()
                        .mt(px(16.0))
                        .text_size(px(20.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(tr_cow!("onboarding.open_project_to_begin")),
                )
                .child(
                    div()
                        .mt(px(8.0))
                        .max_w(px(380.0))
                        .text_center()
                        .text_size(px(12.5))
                        .line_height(px(19.0))
                        .text_color(theme.text_tertiary)
                        .child(tr_cow!("onboarding.description")),
                )
                .child(
                    div()
                        .mt(px(20.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.0))
                        .tab_index(0)
                        .tab_group()
                        .tab_stop(false)
                        .child(
                            Button::new(
                                "onboarding-add-project",
                                tr!("onboarding.open_project_folder"),
                            )
                            .button_style(ButtonStyle::Primary)
                            .track_focus(&self.sidebar_ui.onboarding_add_project_focus)
                            .tab_index(0)
                            .focus_visible(|style| {
                                style.shadow(vec![sidebar_focus_ring(theme.accent)])
                            })
                            .h(px(32.0))
                            .px(px(14.0))
                            .rounded_full()
                            .bg(theme.inverse)
                            .text_color(theme.on_inverse)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .hover(|element| element.opacity(0.9))
                            .active(|element| element.opacity(0.8))
                            .on_activation(cx, |this, _, cx| this.add_project(cx)),
                        )
                        .child(
                            Button::new("onboarding-projectless", tr!("project.no_project"))
                                .button_style(ButtonStyle::Ghost)
                                .icon(icon("xmark", 11.0, theme.text_tertiary))
                                .track_focus(&self.sidebar_ui.onboarding_projectless_focus)
                                .tab_index(1)
                                .focus_visible(|style| {
                                    style.shadow(vec![sidebar_focus_ring(theme.accent)])
                                })
                                .h(px(30.0))
                                .px(px(12.0))
                                .rounded_full()
                                .gap(px(6.0))
                                .text_color(theme.text_secondary)
                                .text_size(px(12.5))
                                .hover(|element| element.bg(theme.overlay))
                                .active(|element| element.bg(theme.overlay_strong))
                                .on_activation(cx, |this, _, cx| {
                                    this.create_projectless_session(cx);
                                }),
                        ),
                );
        }
        let projectless_selected = self.selected_project().is_some_and(Project::is_projectless);
        let project_name = self
            .selected_project()
            .map(|project| {
                if project.is_projectless() {
                    tr!("project.without_a_project")
                } else {
                    self.state.project_display_name(project)
                }
            })
            .unwrap_or_else(|| tr!("project.your_project"));
        let project_selector = ProjectNameSelector::new("empty-state-project", project_name)
            .selected(
                self.command_palette
                    .showing_picker(command_palette::PalettePicker::Projects),
            )
            .track_focus(&self.transcript_control_focus("empty-state-project", cx))
            .tab_index(0)
            .tab_stop(true)
            .on_activation(cx, |this, window, cx| {
                this.open_project_picker_action(&crate::OpenProjectPicker, window, cx);
            });
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px_8()
            .pb(px(52.0))
            .child(icon("sparkles", 20.0, theme.accent))
            .child(
                div()
                    .mt(px(14.0))
                    .flex()
                    .items_baseline()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .when(projectless_selected, |element| {
                        element.child(tr_cow!("onboarding.what_should_we_build"))
                    })
                    .when(!projectless_selected, |element| {
                        element
                            .child(tr_cow!("onboarding.what_should_we_build_in"))
                            .child(project_selector)
                            .child(tr_cow!("onboarding.question_mark"))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_focus_clears_the_mask_and_home_restores_the_original_inset() {
        let rows = [
            SidebarRow::TopSpacer,
            SidebarScope::Waiting.row(),
            SidebarScope::Active.row(),
            SidebarRow::Header(SidebarGroup::Projectless),
        ];
        let offsets = sidebar_row_offsets(&rows);
        let home = sidebar_top_aligned_offset(&rows, 1, sidebar_row_height);
        assert_eq!(home.item_ix, 0);
        assert_eq!(home.offset_in_item, Pixels::ZERO);
        assert_eq!(
            offsets[1] - px(SIDEBAR_TOOLBAR_OVERLAP),
            px(SIDEBAR_TOP_PADDING)
        );
        let target = sidebar_top_aligned_offset(&rows, 3, sidebar_row_height);
        assert_eq!(
            offsets[3] - offsets[target.item_ix] - target.offset_in_item,
            px(SIDEBAR_MASK_HEIGHT)
        );
    }

    #[test]
    fn keyboard_navigation_follows_visible_rows_and_stops_at_edges() {
        let first = SidebarGroup::Project(Uuid::from_u128(1));
        let collapsed = SidebarGroup::Project(Uuid::from_u128(2));
        let rows = [
            SidebarRow::TopSpacer,
            SidebarScope::Waiting.row(),
            SidebarScope::Active.row(),
            SidebarRow::Collection(SidebarCollection::Projects),
            SidebarRow::Header(first),
            SidebarRow::GroupSpacer,
            SidebarRow::Header(collapsed),
        ];
        for (current, key, expected) in [
            (1, "up", None),
            (1, "down", Some(2)),
            (2, "down", Some(4)),
            (4, "down", Some(6)),
            (6, "up", Some(4)),
            (6, "down", None),
            (4, "home", Some(1)),
            (1, "end", Some(6)),
            (2, "space", None),
        ] {
            assert_eq!(
                sidebar_navigation_target(&rows, rows[current], key),
                expected
            );
        }
        assert_eq!(sidebar_navigation_target(&[], rows[0], "down"), None);
        assert_eq!(
            sidebar_navigation_target(&rows, SidebarRow::Session(Uuid::nil()), "down"),
            None,
        );
    }

    #[test]
    fn sidebar_thread_arrows_move_focus_within_the_chat_list() {
        let rows = [
            SidebarRow::Session(Uuid::from_u128(1)),
            SidebarRow::Session(Uuid::from_u128(2)),
        ];
        assert_eq!(sidebar_navigation_target(&rows, rows[0], "down"), Some(1));
        assert_eq!(sidebar_navigation_target(&rows, rows[1], "up"), Some(0));
        assert_eq!(sidebar_navigation_target(&rows, rows[0], "up"), None);
        assert_eq!(sidebar_navigation_target(&rows, rows[1], "down"), None);
        assert_eq!(sidebar_navigation_target(&rows, rows[1], "space"), None);
    }

    #[test]
    fn header_task_counts_include_collapsed_tasks_and_clear_when_they_settle() {
        let root = Path::new("/tmp/.michelle/projects");
        let project = Uuid::from_u128(1);
        let projectless = Uuid::from_u128(2);
        let collection = Uuid::from_u128(3);
        let mut state = PersistedState::empty();
        state.sidebar_collapsed_projects.insert(project);
        state.sidebar_projects_collapsed = true;
        state.projects.push(Project {
            id: projectless,
            name: "Task".into(),
            path: root.join("task"),
            created_at: 0,
        });
        state.sidebar_project_groups.push(SidebarProjectGroup {
            id: collection,
            name: "Work".into(),
            projects: vec![project],
            collapsed: true,
        });
        for (project, status) in [
            (project, SessionStatus::Working),
            (projectless, SessionStatus::Connecting),
            (Uuid::from_u128(4), SessionStatus::Waiting),
        ] {
            let mut session = AgentSession::new(project, ProviderKind::Codex);
            session.status = status;
            session.detail_loaded = false;
            state.sessions.push(session);
        }
        let mut draft = AgentSession::new(Uuid::from_u128(5), ProviderKind::Codex);
        draft.status = SessionStatus::Connecting;
        state.sessions.push(draft);
        assert_eq!(
            sidebar_header_task_counts(&state, &HashSet::new(), Some(root)),
            HashMap::from([
                (
                    SidebarScope::Active.row(),
                    SidebarTaskCounts {
                        active: 2,
                        ..Default::default()
                    }
                ),
                (
                    SidebarRow::Header(SidebarGroup::Project(project)),
                    SidebarTaskCounts {
                        active: 1,
                        ..Default::default()
                    }
                ),
                (
                    SidebarRow::Header(SidebarGroup::Projectless),
                    SidebarTaskCounts {
                        active: 1,
                        ..Default::default()
                    }
                ),
                (
                    SidebarRow::Collection(SidebarCollection::Group(collection)),
                    SidebarTaskCounts {
                        active: 1,
                        ..Default::default()
                    }
                ),
            ])
        );
        state.sidebar_hidden_projects.insert(project);
        assert_eq!(
            sidebar_header_task_counts(&state, &HashSet::new(), Some(root)),
            HashMap::from([
                (
                    SidebarScope::Active.row(),
                    SidebarTaskCounts {
                        active: 1,
                        ..Default::default()
                    }
                ),
                (
                    SidebarRow::Header(SidebarGroup::Projectless),
                    SidebarTaskCounts {
                        active: 1,
                        ..Default::default()
                    }
                ),
            ])
        );
        for session in &mut state.sessions {
            session.status = SessionStatus::Idle;
        }
        let counts = sidebar_header_task_counts(&state, &HashSet::new(), Some(root));
        assert!(counts.values().all(|count| count.active == 0));
        assert!(
            !counts.contains_key(&SidebarRow::Collection(SidebarCollection::Group(
                collection
            )))
        );
    }

    #[test]
    fn active_filter_counts_running_and_unseen_chats_across_projects() {
        let project = Uuid::from_u128(1);
        let other_project = Uuid::from_u128(2);
        let collection = Uuid::from_u128(3);
        let mut state = PersistedState::empty();
        state.sidebar_project_groups.push(SidebarProjectGroup {
            id: collection,
            name: "Work".into(),
            projects: vec![project, other_project],
            collapsed: true,
        });
        let mut notifications = notifications::model::NotificationsModel::new(None);
        for (project, status, unseen) in [
            (project, SessionStatus::Working, false),
            (project, SessionStatus::Connecting, false),
            (project, SessionStatus::Idle, true),
            (project, SessionStatus::Idle, false),
            (project, SessionStatus::Failed, true),
            (project, SessionStatus::Failed, false),
            (project, SessionStatus::Waiting, true),
            (project, SessionStatus::Background, true),
            (other_project, SessionStatus::Idle, true),
        ] {
            let mut session = AgentSession::new(project, ProviderKind::Codex);
            session.detail_loaded = false;
            session.status = status;
            if unseen {
                notifications.record_session_completion(session.id, None);
            }
            state.sessions.push(session);
        }
        let project_header = SidebarRow::Header(SidebarGroup::Project(project));
        let collection_header = SidebarRow::Collection(SidebarCollection::Group(collection));
        let counts = sidebar_header_task_counts(&state, &notifications.unseen_completions, None);
        assert_eq!(
            counts[&project_header],
            SidebarTaskCounts {
                active: 2,
                succeeded: 1,
                failed: 1
            }
        );
        assert_eq!(
            counts[&collection_header],
            SidebarTaskCounts {
                active: 2,
                succeeded: 2,
                failed: 1
            }
        );

        assert_eq!(
            counts[&SidebarScope::Active.row()],
            counts[&collection_header]
        );

        // Expanding a collection does not acknowledge its chats' results.
        state.sidebar_project_groups[0].collapsed = false;
        assert_eq!(
            sidebar_header_task_counts(&state, &notifications.unseen_completions, None),
            counts
        );

        notifications.clear_session_completion(state.sessions[2].id);
        notifications.clear_session_completion(state.sessions[4].id);
        let counts = sidebar_header_task_counts(&state, &notifications.unseen_completions, None);
        assert_eq!(
            counts[&project_header],
            SidebarTaskCounts {
                active: 2,
                ..Default::default()
            }
        );
        assert_eq!(
            counts[&collection_header],
            SidebarTaskCounts {
                active: 2,
                succeeded: 1,
                failed: 0
            }
        );
        assert_eq!(
            counts[&SidebarScope::Active.row()],
            counts[&collection_header]
        );
        notifications.clear_session_completion(state.sessions[8].id);
        for session in &mut state.sessions {
            if session.status.is_busy() {
                session.status = SessionStatus::Idle;
            }
            notifications.clear_session_completion(session.id);
        }
        let counts = sidebar_header_task_counts(&state, &notifications.unseen_completions, None);
        assert!(counts.is_empty());
    }

    #[test]
    fn sidebar_recency_uses_last_reply_with_creation_fallback() {
        let project_id = Uuid::new_v4();
        let mut renamed_old_session = AgentSession::new(project_id, ProviderKind::Codex);
        renamed_old_session.created_at = 10;
        renamed_old_session.last_reply_at = Some(20);
        renamed_old_session.updated_at = 1_000;

        let mut newer_unanswered_session = AgentSession::new(project_id, ProviderKind::Codex);
        newer_unanswered_session.created_at = 30;
        newer_unanswered_session.last_reply_at = None;
        newer_unanswered_session.updated_at = 30;

        assert_eq!(sidebar_session_timestamp(&renamed_old_session), 20);
        assert_eq!(sidebar_session_timestamp(&newer_unanswered_session), 30);

        let mut sessions = vec![&renamed_old_session, &newer_unanswered_session];
        sort_sidebar_sessions(&mut sessions);
        assert_eq!(sessions[0].id, newer_unanswered_session.id);

        let mut latest_message = Message::new(MessageRole::User, "Latest message");
        latest_message.created_at = 40;
        renamed_old_session.messages.push(latest_message);
        let mut sessions = vec![&newer_unanswered_session, &renamed_old_session];
        sort_sidebar_sessions(&mut sessions);
        assert_eq!(sessions[0].id, renamed_old_session.id);
    }

    #[test]
    fn sidebar_project_order_is_seeded_once_and_remains_manual() {
        let older = Project {
            id: Uuid::from_u128(1),
            created_at: 10,
            ..Project::from_path(PathBuf::from("/tmp/older"))
        };
        let newer = Project {
            id: Uuid::from_u128(2),
            created_at: 20,
            ..Project::from_path(PathBuf::from("/tmp/newer"))
        };
        let mut state = PersistedState::empty();
        state.projects = vec![older.clone(), newer.clone()];
        assert!(initialize_sidebar_project_order(&mut state));
        assert_eq!(state.sidebar_project_order, [newer.id, older.id]);
        assert!(move_sidebar_item(
            &mut state.sidebar_project_order,
            older.id,
            newer.id,
            false
        ));
        assert!(!initialize_sidebar_project_order(&mut state));
        assert_eq!(state.sidebar_project_order, [older.id, newer.id]);
        assert!(sidebar_reorder_siblings(&[], SidebarRow::Session(Uuid::nil())).is_empty());
    }

    #[test]
    fn standalone_chats_follow_projects_and_folders() {
        let project = SidebarGroup::Project(Uuid::from_u128(1));
        let chat = Uuid::from_u128(2);
        let mut rows = Vec::new();
        append_sidebar_project_collections(
            &mut rows,
            vec![
                vec![SidebarRow::Header(project), SidebarRow::GroupSpacer],
                vec![
                    SidebarRow::Header(SidebarGroup::Projectless),
                    SidebarRow::Session(chat),
                    SidebarRow::GroupSpacer,
                ],
            ],
            &[],
            &HashSet::new(),
        );
        assert_eq!(
            rows,
            vec![
                SidebarRow::Collection(SidebarCollection::Projects),
                SidebarRow::Header(project),
                SidebarRow::Header(SidebarGroup::Projectless),
                SidebarRow::Session(chat),
                SidebarRow::GroupSpacer,
            ]
        );
    }

    #[test]
    fn removed_sidebar_projects_hide_empty_headers_and_chats() {
        let project = Uuid::from_u128(1);
        let empty_project = Uuid::from_u128(2);
        let other = Uuid::from_u128(3);
        let chat = Uuid::from_u128(4);
        let sections = vec![
            vec![
                SidebarRow::Header(SidebarGroup::Project(project)),
                SidebarRow::Session(chat),
            ],
            vec![SidebarRow::Header(SidebarGroup::Project(empty_project))],
            vec![SidebarRow::Header(SidebarGroup::Project(other))],
        ];
        let mut rows = Vec::new();
        append_sidebar_project_collections(
            &mut rows,
            sections,
            &[],
            &HashSet::from([project, empty_project]),
        );
        assert_eq!(
            rows,
            vec![
                SidebarRow::Collection(SidebarCollection::Projects),
                SidebarRow::Header(SidebarGroup::Project(other)),
            ]
        );
    }

    #[test]
    fn ungrouped_projects_and_folders_share_the_projects_section() {
        let project = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        let a = Uuid::from_u128(10);
        let b = Uuid::from_u128(20);
        let section = |id| {
            vec![
                SidebarRow::Header(SidebarGroup::Project(id)),
                SidebarRow::GroupSpacer,
            ]
        };
        let mut groups = vec![
            SidebarProjectGroup {
                id: a,
                name: "Work".into(),
                projects: vec![project],
                collapsed: false,
            },
            SidebarProjectGroup {
                id: b,
                name: "Empty".into(),
                projects: Vec::new(),
                collapsed: false,
            },
        ];
        let build = |groups: &[SidebarProjectGroup]| {
            let mut rows = Vec::new();
            append_sidebar_project_collections(
                &mut rows,
                vec![section(other), section(project)],
                groups,
                &HashSet::new(),
            );
            rows
        };
        let rows = build(&groups);
        assert_eq!(
            build(&[]),
            vec![
                SidebarRow::Collection(SidebarCollection::Projects),
                SidebarRow::Header(SidebarGroup::Project(other)),
                SidebarRow::Header(SidebarGroup::Project(project)),
            ]
        );
        assert_eq!(
            rows,
            vec![
                SidebarRow::Collection(SidebarCollection::Projects),
                SidebarRow::Header(SidebarGroup::Project(other)),
                SidebarRow::Collection(SidebarCollection::Group(a)),
                SidebarRow::Header(SidebarGroup::Project(project)),
                SidebarRow::Collection(SidebarCollection::Group(b)),
            ]
        );
        groups[0].collapsed = true;
        let rows = build(&groups);
        assert!(!rows.contains(&SidebarRow::Header(SidebarGroup::Project(project))));
        assert!(rows.contains(&SidebarRow::Header(SidebarGroup::Project(other))));
        assert!(rows.contains(&SidebarRow::Collection(SidebarCollection::Group(a))));
        groups.swap(0, 1);
        groups[0].projects.push(other);
        assert_eq!(
            build(&groups),
            vec![
                SidebarRow::Collection(SidebarCollection::Projects),
                SidebarRow::Collection(SidebarCollection::Group(b)),
                SidebarRow::Header(SidebarGroup::Project(other)),
                SidebarRow::Collection(SidebarCollection::Group(a)),
            ]
        );
    }

    #[test]
    fn legacy_project_pins_do_not_change_folder_counts() {
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/former-pin"));
        let project = state.projects[0].id;
        let folder = state.create_sidebar_project_group("Work").unwrap();
        state.move_project_to_sidebar_group(project, Some(folder));
        state.sidebar_pinned_projects.insert(project);
        state.sessions[0].status = SessionStatus::Working;
        state.sessions[0].detail_loaded = false;
        let counts = sidebar_header_task_counts(&state, &HashSet::new(), None);
        assert_eq!(
            counts[&SidebarRow::Collection(SidebarCollection::Group(folder))].active,
            1
        );
    }

    #[test]
    fn sidebar_drag_preview_previews_whole_sections_without_changing_the_original_order() {
        let source = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        let third = Uuid::from_u128(3);
        let session = SidebarRow::Session(Uuid::from_u128(100));
        let other_session = SidebarRow::Session(Uuid::from_u128(200));
        let collection = SidebarRow::Collection(SidebarCollection::Group(Uuid::from_u128(10)));
        let header = |id| SidebarRow::Header(SidebarGroup::Project(id));
        let original = Rc::new(vec![
            collection,
            header(source),
            session,
            header(other),
            other_session,
            header(third),
            SidebarRow::GroupSpacer,
            SidebarRow::Collection(SidebarCollection::Projects),
            SidebarRow::Header(SidebarGroup::Projectless),
            SidebarRow::GroupSpacer,
        ]);
        let preview = |rows: Rc<Vec<SidebarRow>>| SidebarDragPreview {
            row: header(source),
            offsets: sidebar_row_offsets(&rows),
            rows,
            destination: None,
            bounds: Bounds::default(),
            cursor_offset: gpui::Point::default(),
            task_counts: None,
        };

        let projects = SidebarRow::Collection(SidebarCollection::Projects);
        let mut to_root = preview(Rc::new(vec![
            projects,
            collection,
            header(source),
            SidebarRow::GroupSpacer,
        ]));
        assert!(to_root.move_project(px(10.0)));
        assert_eq!(
            to_root.destination,
            Some((SidebarCollection::Projects, None))
        );
        assert_eq!(to_root.rows[..3], [projects, header(source), collection]);
        let mut into_folder = preview(Rc::new(vec![
            projects,
            header(source),
            collection,
            header(other),
            header(third),
        ]));
        assert!(into_folder.move_project(into_folder.offsets[3] + px(17.0)));
        assert_eq!(
            into_folder.destination,
            Some((SidebarCollection::Group(Uuid::from_u128(10)), Some(third)))
        );
        assert_eq!(
            into_folder.rows.as_slice(),
            [
                projects,
                collection,
                header(other),
                header(source),
                header(third)
            ]
        );
        let project_drag = SidebarDrag {
            row: header(source),
            move_to_project: false,
            label: "Project".into(),
            michelle: WeakEntity::new_invalid(),
            preview: Rc::new(RefCell::new(Some(into_folder))),
        };
        assert!(Michelle::can_drop_on_sidebar_project(
            &project_drag,
            SidebarGroup::Project(other)
        ));
        assert!(!Michelle::can_drop_on_sidebar_project(
            &project_drag,
            SidebarGroup::Projectless
        ));
        let mut manual = preview(original.clone());
        let other_y = manual.offsets[3];
        assert!(!manual.move_project(other_y + px(15.0)));
        assert!(manual.move_project(other_y + px(17.0)));
        assert_eq!(
            &manual.rows[1..6],
            &[
                header(other),
                other_session,
                header(source),
                session,
                header(third)
            ]
        );
        assert_eq!(
            manual.destination,
            Some((SidebarCollection::Group(Uuid::from_u128(10)), Some(third)))
        );
        // The placeholder absorbs subsequent movement, preventing oscillation.
        assert!(!manual.move_project(other_y + px(17.0)));
        assert!(manual.move_project(manual.offsets[1] + px(15.0)));
        assert_eq!(manual.rows, original);
        let project_y = manual.offsets[1] + px(15.0);
        let destination = manual.destination;
        assert!(destination.is_some());
        for invalid_y in [
            px(-10.0),
            *manual.offsets.last().unwrap() + px(10.0),
            manual.offsets[8] + px(15.0),
        ] {
            assert!(!manual.move_project(invalid_y));
            assert_eq!(manual.project_drop_destination(invalid_y), None);
        }
        assert_eq!(manual.project_drop_destination(project_y), destination);

        assert_eq!(
            &original[1..6],
            &[
                header(source),
                session,
                header(other),
                other_session,
                header(third)
            ]
        );
    }

    #[test]
    fn sidebar_drag_previews_folders_within_their_boundaries() {
        let a = SidebarRow::Collection(SidebarCollection::Group(Uuid::from_u128(10)));
        let b = SidebarRow::Collection(SidebarCollection::Group(Uuid::from_u128(20)));
        let c = SidebarRow::Collection(SidebarCollection::Group(Uuid::from_u128(30)));
        let project = SidebarRow::Header(SidebarGroup::Project(Uuid::from_u128(1)));
        let other_project = SidebarRow::Header(SidebarGroup::Project(Uuid::from_u128(2)));
        let first = SidebarRow::Session(Uuid::from_u128(100));
        let other = SidebarRow::Session(Uuid::from_u128(400));
        let preview = |row, rows: Rc<Vec<SidebarRow>>| SidebarDragPreview {
            row,
            offsets: sidebar_row_offsets(&rows),
            rows,
            destination: None,
            bounds: Bounds::default(),
            cursor_offset: gpui::Point::default(),
            task_counts: None,
        };
        let original = Rc::new(vec![
            a,
            project,
            first,
            SidebarRow::GroupSpacer,
            b,
            SidebarRow::GroupSpacer,
            c,
            other_project,
            other,
            SidebarRow::GroupSpacer,
            SidebarRow::Header(SidebarGroup::Projectless),
            SidebarRow::GroupSpacer,
        ]);
        let mut groups = preview(a, original.clone());
        let b_y = groups.offsets[4];
        let before_midpoint = sidebar_row_height(b) / 2.0 - px(1.0);
        let after_midpoint = sidebar_row_height(b) / 2.0 + px(1.0);
        assert!(!groups.move_row(b_y + before_midpoint));
        assert!(groups.move_row(b_y + after_midpoint));
        assert_eq!(
            &groups.rows[0..6],
            &[
                b,
                SidebarRow::GroupSpacer,
                a,
                project,
                first,
                SidebarRow::GroupSpacer
            ]
        );
        assert!(!groups.move_row(b_y + after_midpoint));
        assert!(groups.move_row(groups.offsets[6] + after_midpoint));
        assert_eq!(
            &groups.rows[2..10],
            &[
                c,
                other_project,
                other,
                SidebarRow::GroupSpacer,
                a,
                project,
                first,
                SidebarRow::GroupSpacer
            ]
        );
        assert!(!groups.move_row(groups.offsets[10] + after_midpoint));
        assert!(groups.move_row(groups.offsets[0] + before_midpoint));
        assert_eq!(groups.rows, original);
        // A collapsed/empty collection still moves together with its spacer.
        let mut collapsed = preview(b, original.clone());
        assert!(collapsed.move_row(collapsed.offsets[6] + after_midpoint));
        assert_eq!(
            &collapsed.rows[4..10],
            &[
                c,
                other_project,
                other,
                SidebarRow::GroupSpacer,
                b,
                SidebarRow::GroupSpacer
            ]
        );
        assert!(
            !preview(
                SidebarRow::Collection(SidebarCollection::Projects),
                original.clone(),
            )
            .move_row(px(90.0))
        );
        assert_eq!(groups.rows, original);
    }

    #[test]
    fn sidebar_reorder_animation_retargets_from_visible_positions_and_finishes() {
        let a = SidebarRow::Header(SidebarGroup::Project(Uuid::from_u128(1)));
        let b = SidebarRow::Header(SidebarGroup::Project(Uuid::from_u128(2)));
        let chat_a = SidebarRow::Session(Uuid::from_u128(100));
        let chat_b = SidebarRow::Session(Uuid::from_u128(200));
        let old = [
            SidebarRow::TopSpacer,
            a,
            chat_a,
            SidebarRow::GroupSpacer,
            b,
            chat_b,
            SidebarRow::GroupSpacer,
        ];
        let new = [
            SidebarRow::TopSpacer,
            b,
            chat_b,
            SidebarRow::GroupSpacer,
            a,
            chat_a,
            SidebarRow::GroupSpacer,
        ];
        let now = Instant::now();
        let animation = SidebarReorderAnimation::between(&old, &new, None, None, now).unwrap();
        let section_height = sidebar_row_height(a)
            + sidebar_row_height(chat_a)
            + sidebar_row_height(SidebarRow::GroupSpacer);
        assert_eq!(animation.offsets[&a], -section_height);
        assert_eq!(animation.offsets[&b], section_height);
        assert_eq!(animation.offsets[&chat_a], animation.offsets[&a]);
        assert_eq!(animation.offsets[&chat_b], animation.offsets[&b]);
        assert!(!animation.offsets.contains_key(&SidebarRow::TopSpacer));
        assert!(!animation.offsets.contains_key(&SidebarRow::GroupSpacer));
        assert_eq!(animation.remaining_at(now), 1.0);
        let interrupted_at = now + SIDEBAR_REORDER_DURATION / 2;
        let remaining = animation.remaining_at(interrupted_at);
        assert!(remaining > 0.0 && remaining < 0.5);
        let reversed =
            SidebarReorderAnimation::between(&new, &old, Some(&animation), None, interrupted_at)
                .unwrap();
        let old_y = sidebar_row_offsets(&old);
        let new_y = sidebar_row_offsets(&new);
        assert_eq!(old_y[1] - px(SIDEBAR_TOOLBAR_OVERLAP), px(6.0));
        assert_eq!(new_y[1], old_y[1]);
        for (index, row) in old
            .iter()
            .enumerate()
            .filter(|(_, row)| animation.offsets.contains_key(*row))
        {
            let new_index = new.iter().position(|candidate| candidate == row).unwrap();
            let visible_before = new_y[new_index] + animation.offsets[row] * remaining;
            let visible_after = old_y[index] + reversed.offsets[row];
            assert!((visible_before - visible_after).abs() < px(0.001));
        }
        assert_eq!(animation.remaining_at(now + SIDEBAR_REORDER_DURATION), 0.0);
        assert_eq!(
            reversed.remaining_at(interrupted_at + SIDEBAR_REORDER_DURATION),
            0.0
        );
        assert!(SidebarReorderAnimation::between(&old, &old, None, None, now).is_none());
        // The lifted row lands directly in its slot when the mouse is released.
        let lifted = SidebarReorderAnimation::between(&old, &new, None, Some(a), now).unwrap();
        assert!(!lifted.offsets.contains_key(&a));
        let cancelled =
            SidebarReorderAnimation::between(&new, &old, Some(&lifted), None, interrupted_at)
                .unwrap();
        assert!(!cancelled.offsets.contains_key(&a));
    }

    #[test]
    fn projectless_sidebar_projects_are_paths_under_the_workspace_root() {
        let root = Path::new("/tmp/.michelle/projects");
        let projectless = Project {
            id: Uuid::from_u128(1),
            name: "Task".to_owned(),
            path: root.join("2026-08-23/task"),
            created_at: 0,
        };
        let ordinary = Project {
            id: Uuid::from_u128(2),
            name: "Ordinary".to_owned(),
            path: PathBuf::from("/tmp/dev/ordinary"),
            created_at: 0,
        };

        assert!(sidebar_project_is_projectless(&projectless, Some(root)));
        assert!(!sidebar_project_is_projectless(&ordinary, Some(root)));
        assert!(!sidebar_project_is_projectless(&projectless, None));
    }

    #[test]
    fn pending_session_replaces_sidebar_selection_immediately() {
        let current = Uuid::from_u128(1);
        let pending = Uuid::from_u128(2);

        assert!(!sidebar_session_selected(
            Some(current),
            Some(pending),
            current
        ));
        assert!(sidebar_session_selected(
            Some(current),
            Some(pending),
            pending
        ));
        assert!(sidebar_session_selected(Some(current), None, current));
    }

    #[test]
    fn selected_session_uses_nearest_bottom_edge_for_an_unmeasured_lower_row() {
        let target = Uuid::from_u128(31);
        let rows = (1..=40)
            .map(|id| SidebarRow::Session(Uuid::from_u128(id)))
            .collect::<Vec<_>>();

        let index = sidebar_session_row_index(&rows, target).unwrap();
        assert_eq!(index, 30);
        for scope in [
            SidebarScope::Active,
            SidebarScope::Project(SidebarGroup::Projectless),
        ] {
            let height = scope.thread_list_row_height();
            let home = sidebar_top_aligned_offset(&rows, 0, |_| height);
            assert_eq!(home.offset_in_item, Pixels::ZERO);
            for target in [1, index] {
                let top = sidebar_top_aligned_offset(&rows, target, |_| height);
                assert_eq!(top.item_ix, target - 1);
                let padding = if top.item_ix == 0 {
                    px(threads::THREAD_TOP_PADDING)
                } else {
                    Pixels::ZERO
                };
                assert_eq!(
                    padding + height - top.offset_in_item,
                    px(scrollbar::EDGE_FADE_HEIGHT)
                );
            }
            let offset = sidebar_bottom_aligned_offset(&rows, index, px(400.0), |_| height);
            assert!(offset.offset_in_item > Pixels::ZERO);
            assert!(offset.offset_in_item < height);
            let visible_height =
                height * (index - offset.item_ix + 1) as f32 - offset.offset_in_item;
            assert_eq!(visible_height, px(400.0));
        }
        assert_eq!(sidebar_session_row_index(&rows, Uuid::from_u128(41)), None);
    }
}
