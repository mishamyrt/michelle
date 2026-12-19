//! Window-wide commands and active chat search.
//!
//! The search field keeps real focus while the list cursor is drawn, matching
//! native pickers and Zed's command palette. Metadata results rebuild when the
//! query changes; persisted transcript matches join from a debounced background
//! SQLite scan. Caret blinks therefore repaint one in-memory snapshot instead
//! of re-fuzzy-matching history or touching storage every frame.

use gpui::{KeyBinding, StyledText, TextRun, actions};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Matcher, Utf32Str};

mod chats;
mod options;
mod rename;
mod scroll;
mod worktrees;
use super::model_picker::traits::ModelTrait;
use super::task_switcher::MAX_RECENT_TASKS;
use super::*;
use crate::ui::squircle::{SquircleStyled, squircle};
use crate::ui::{SearchPalette, StyledTypography, TextStyle};
pub(super) use options::OptionMenu;
pub(super) use rename::RenameTarget;

actions!(
    michelle_command_palette,
    [
        SelectNext,
        SelectPrevious,
        SelectFirst,
        SelectLast,
        SelectPageDown,
        SelectPageUp,
        Confirm,
        CycleRenameFocus,
        OpenSubmenu,
        Back,
        Dismiss
    ]
);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = michelle_command_palette, no_json)]
struct OpenRecentTask(usize);

const SEARCH_CONTEXT: &str = "CommandPalette > TextInput";
const RECENT_TASK_SHORTCUTS: [(&str, &str); MAX_RECENT_TASKS] = [
    ("cmd-1", "⌘1"),
    ("cmd-2", "⌘2"),
    ("cmd-3", "⌘3"),
    ("cmd-4", "⌘4"),
    ("cmd-5", "⌘5"),
];
const MAX_RESUME_RESULTS: usize = 30;
const PROVIDER_SESSION_CATALOG_LIMIT: usize = 250;
const MESSAGE_SEARCH_CACHE_CAPACITY: usize = 24;
const PAGE_STEP: isize = 7;
const MESSAGE_SEARCH_DEBOUNCE: Duration = Duration::from_millis(90);
const SEARCH_ROW_HEIGHT: f32 = SearchPalette::HEADER_HEIGHT;
const SECTION_HEADER_HEIGHT: f32 = SearchPalette::ROW_HEIGHT;
const RESULTS_GAP: f32 = SearchPalette::RESULTS_GAP;
const RESULT_ROW_HEIGHT: f32 = SearchPalette::ROW_HEIGHT;
const CONTENT_RESULT_ROW_HEIGHT: f32 = 44.0;
const EMPTY_RESULTS_HEIGHT: f32 = 150.0;
const CARD_INSETS: f32 = SEARCH_ROW_HEIGHT + SearchPalette::INSET;
const MAX_CARD_HEIGHT: f32 = 468.0;

/// Bind list navigation beneath the focused one-line input. This is registered
/// after the input's bindings, although the more-specific key context would
/// win either way.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", CycleRenameFocus, Some("RenamePalette")),
        KeyBinding::new("shift-tab", CycleRenameFocus, Some("RenamePalette")),
        KeyBinding::new("enter", Confirm, Some("RenamePalette > TextInput")),
        KeyBinding::new("escape", Dismiss, Some("RenamePalette")),
        KeyBinding::new("down", SelectNext, Some(SEARCH_CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(SEARCH_CONTEXT)),
        KeyBinding::new("ctrl-n", SelectNext, Some(SEARCH_CONTEXT)),
        KeyBinding::new("ctrl-p", SelectPrevious, Some(SEARCH_CONTEXT)),
        KeyBinding::new("tab", SelectNext, Some(SEARCH_CONTEXT)),
        KeyBinding::new("shift-tab", SelectPrevious, Some(SEARCH_CONTEXT)),
        KeyBinding::new("home", SelectFirst, Some(SEARCH_CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(SEARCH_CONTEXT)),
        KeyBinding::new("pagedown", SelectPageDown, Some(SEARCH_CONTEXT)),
        KeyBinding::new("pageup", SelectPageUp, Some(SEARCH_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(SEARCH_CONTEXT)),
        KeyBinding::new("right", OpenSubmenu, Some(SEARCH_CONTEXT)),
        KeyBinding::new("left", Back, Some(SEARCH_CONTEXT)),
        KeyBinding::new("backspace", Back, Some(SEARCH_CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some("CommandPalette")),
    ]);
    cx.bind_keys(
        RECENT_TASK_SHORTCUTS
            .iter()
            .enumerate()
            .map(|(slot, &(key, _))| {
                KeyBinding::new(key, OpenRecentTask(slot), Some("CommandPalette"))
            }),
    );
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum PaletteSection {
    Chats,
    Sessions,
    Providers,
    Mode,
    Workspace,
    Worktrees,
    Reasoning,
    ServiceTier,
    ContextWindow,
    Commands,
    Settings,
}

impl PaletteSection {
    fn has_header(self) -> bool {
        !matches!(
            self,
            Self::Commands
                | Self::Chats
                | Self::Providers
                | Self::Mode
                | Self::Workspace
                | Self::Reasoning
        )
    }

    fn label(self) -> String {
        crate::i18n::translate(match self {
            Self::Chats => "sidebar.chats",
            Self::Sessions => "command_palette.sessions",
            Self::Providers => "command_palette.providers",
            Self::Mode => "command_palette.mode",
            Self::Workspace => "command_palette.workspace",
            Self::Worktrees => "command_palette.worktrees",
            Self::Reasoning => "models.reasoning",
            Self::ServiceTier => "models.service_tier",
            Self::ContextWindow => "models.context_window",
            Self::Commands => "command_palette.commands",
            Self::Settings => "command_palette.settings",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaletteIcon {
    None,
    Choice(bool),
    Asset(&'static str),
    Provider(ProviderKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaletteIdentifier {
    TaskId,
    AgentCliThreadId,
}

impl PaletteIdentifier {
    const ALL: [Self; 2] = [Self::TaskId, Self::AgentCliThreadId];

    fn value(self, session: Option<&AgentSession>) -> Option<String> {
        let session = session?;
        match self {
            Self::TaskId => Some(session.id.to_string()),
            Self::AgentCliThreadId => session.provider_native_id().map(str::to_owned),
        }
    }

    fn label(self) -> String {
        tr!(match self {
            Self::TaskId => "command_palette.copy_task_id",
            Self::AgentCliThreadId => "command_palette.copy_agent_cli_thread_id",
        })
    }

    fn copied_message(self) -> String {
        tr!(match self {
            Self::TaskId => "command_palette.task_id_copied",
            Self::AgentCliThreadId => "command_palette.agent_cli_thread_id_copied",
        })
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::TaskId => "copy task id uuid identifier session debug",
            Self::AgentCliThreadId => {
                "copy agent cli thread id native session uuid identifier codex claude debug"
            }
        }
    }
}

/// These pickers own a virtualized list and a search field independent of their parent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PalettePicker {
    Projects,
    Models,
    Branches,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PaletteAction {
    Rename(RenameTarget, String),
    NewTask,
    Chats,
    Resume,
    ChooseResumeProvider,
    SelectResumeProvider(ProviderKind),
    ResumeProviderSession(ProviderSessionSummary),
    OpenProject,
    FocusComposer,
    OpenTerminal,
    CopyIdentifier(PaletteIdentifier),
    Picker(PalettePicker),
    SetWorkspace(Uuid, SessionWorkspace),
    Options(OptionMenu),
    SetTrait(Uuid, ModelTrait, String),
    SetMode(Uuid, RuntimeMode),
    ToggleUsage,
    CollapseSidebarGroups,
    ToggleSidebar,
    ToggleRightPanel,
    OpenSettings(SettingsPage),
    SelectTask(Uuid),
}

impl PaletteAction {
    fn has_submenu(&self) -> bool {
        matches!(
            self,
            Self::Chats
                | Self::Resume
                | Self::ChooseResumeProvider
                | Self::Picker(_)
                | Self::Options(_)
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum CommandPaletteView {
    #[default]
    Commands,
    Rename(RenameTarget),
    Chats,
    Resume,
    ResumeProviders,
    Options(OptionMenu),
}

impl CommandPaletteView {
    fn placeholder(self, state: &PersistedState) -> String {
        match self {
            Self::Rename(target) => target.current_name(state),
            CommandPaletteView::Commands => tr!("command_palette.placeholder"),
            CommandPaletteView::Chats => tr!("command_palette.chats_placeholder"),
            CommandPaletteView::Options(OptionMenu::Workspace) => {
                tr!("command_palette.workspace_placeholder")
            }
            CommandPaletteView::Options(_) => tr!("command_palette.options_placeholder"),
            CommandPaletteView::Resume => tr!("command_palette.resume_placeholder"),
            CommandPaletteView::ResumeProviders => {
                tr!("command_palette.resume_provider_placeholder")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct CommandPaletteItem {
    section: PaletteSection,
    label: String,
    detail: Option<String>,
    icon: PaletteIcon,
    shortcut: Option<&'static str>,
    action: PaletteAction,
    content_match: Option<crate::persistence::SessionMessageMatch>,
    search_text: String,
    order: usize,
    recency: u64,
}

impl CommandPaletteItem {
    fn is_named_worktree(&self) -> bool {
        matches!(
            self.action,
            PaletteAction::SetWorkspace(_, SessionWorkspace::NewWorktree { name: Some(_), .. })
        )
    }

    fn command(
        section: PaletteSection,
        label: String,
        icon: &'static str,
        shortcut: Option<&'static str>,
        action: PaletteAction,
        keywords: &'static str,
        order: usize,
    ) -> Self {
        let search_text = format!("{label} {keywords}");
        Self {
            section,
            label,
            detail: None,
            icon: PaletteIcon::Asset(icon),
            shortcut,
            action,
            content_match: None,
            search_text,
            order,
            recency: 0,
        }
    }
}

struct ScoredPaletteItem {
    score: u32,
    item: CommandPaletteItem,
}

fn recent_task_result_index(results: &[CommandPaletteItem], slot: usize) -> Option<usize> {
    results
        .get(slot)
        .filter(|item| item.section == PaletteSection::Chats && item.shortcut.is_some())
        .map(|_| slot)
}

pub(super) fn next_selection_index(selected: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let selected = selected.min(len - 1);
    Some(if delta == isize::MIN {
        0
    } else if delta == isize::MAX {
        len - 1
    } else if delta.unsigned_abs() > 1 {
        (selected as isize + delta).clamp(0, len.saturating_sub(1) as isize) as usize
    } else {
        (selected as isize + delta).rem_euclid(len as isize) as usize
    })
}

fn palette_content_match_text(
    matched: &crate::persistence::SessionMessageMatch,
    query: &str,
    window: &Window,
    theme: Theme,
    highlighted: bool,
) -> StyledText {
    let (source_label, source_color) = match matched.source {
        MessageRole::User => (tr!("command_palette.you"), theme.palette_color(4)),
        MessageRole::Assistant | MessageRole::System => {
            (tr!("command_palette.agent"), theme.success)
        }
    };
    let secondary_color = if highlighted {
        theme.menu_selection.foreground
    } else {
        theme.text_secondary
    };
    let tertiary_color = if highlighted {
        theme.menu_selection.foreground
    } else {
        theme.text_tertiary
    };
    let label = format!("{source_label}: ");
    let mut text = String::with_capacity(label.len() + matched.snippet.len());
    text.push_str(&label);
    text.push_str(&matched.snippet);

    let mut normal_font = window.text_style().font();
    normal_font.weight = FontWeight::NORMAL;
    let mut emphasized_font = normal_font.clone();
    emphasized_font.weight = FontWeight::SEMIBOLD;
    let mut runs = vec![TextRun {
        len: label.len(),
        font: emphasized_font.clone(),
        color: if highlighted {
            secondary_color
        } else {
            source_color
        },
        background_color: None,
        underline: None,
        strikethrough: None,
    }];

    let query = query.trim();
    let match_range = (!query.is_empty())
        .then(|| {
            matched
                .snippet
                .to_ascii_lowercase()
                .find(&query.to_ascii_lowercase())
                .map(|start| start..start + query.len())
        })
        .flatten();
    let mut push = |len: usize, font, color| {
        if len > 0 {
            runs.push(TextRun {
                len,
                font,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    };
    if let Some(range) = match_range {
        push(range.start, normal_font.clone(), tertiary_color);
        push(range.len(), emphasized_font, secondary_color);
        push(
            matched.snippet.len().saturating_sub(range.end),
            normal_font,
            tertiary_color,
        );
    } else {
        push(matched.snippet.len(), normal_font, tertiary_color);
    }
    StyledText::new(text).with_runs(runs)
}

fn command_palette_row_height(item: &CommandPaletteItem) -> f32 {
    if item.content_match.is_some() || item.is_named_worktree() {
        CONTENT_RESULT_ROW_HEIGHT
    } else {
        RESULT_ROW_HEIGHT
    }
}

fn should_show_command_palette_empty_state(result_count: usize, search_pending: bool) -> bool {
    result_count == 0 && !search_pending
}

fn should_keep_previous_command_palette_results(
    next_result_count: usize,
    search_pending: bool,
    previous_result_count: usize,
) -> bool {
    next_result_count == 0 && search_pending && previous_result_count > 0
}

fn same_provider_session(left: &ProviderResumeCursor, right: &ProviderResumeCursor) -> bool {
    left.provider() == right.provider() && left.native_id() == right.native_id()
}

fn command_palette_results_height(
    results: &[CommandPaletteItem],
    show_empty_state: bool,
    available: f32,
) -> f32 {
    if show_empty_state {
        return EMPTY_RESULTS_HEIGHT.min(available);
    }
    let mut previous = None;
    let mut height = RESULTS_GAP.min(available);
    for item in results {
        let mut next = height + command_palette_row_height(item);
        if previous != Some(item.section) {
            if item.section.has_header() {
                next += SECTION_HEADER_HEIGHT;
            } else if previous.is_some() {
                next += RESULTS_GAP;
            }
        }
        if next > available {
            return available;
        }
        height = next;
        previous = Some(item.section);
    }
    height
}

fn command_palette_layer(top: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id("command-palette-layer")
        .absolute()
        .inset_0()
        .occlude()
        .px(px(24.0))
        .pt(px(top))
        .flex()
        .items_start()
        .justify_center()
}

fn command_palette_results_container(
    height: f32,
    has_results: bool,
    scroll: &ScrollHandle,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("command-palette-results")
        .map(|list| SearchPalette::viewport(list, height))
        .pb(px(SearchPalette::INSET))
        .overflow_y_scroll()
        .track_scroll(scroll)
        // GPUI includes padding, but excludes the first child's margin, in scroll limits.
        .when(has_results, |list| list.pt(px(RESULTS_GAP)))
}

fn reveal_command_palette_item(scroll: &ScrollHandle, index: usize) {
    let Some(item) = scroll.bounds_for_item(index) else {
        scroll.scroll_to_item(index);
        return;
    };
    let bounds = scroll.bounds();
    let top = bounds.top() + px(RESULTS_GAP);
    let bottom = bounds.bottom() - px(SearchPalette::INSET);
    let mut offset = scroll.offset();
    if item.size.height > bottom - top || item.top() + offset.y < top {
        offset.y = top - item.top();
    } else if item.bottom() + offset.y > bottom {
        offset.y = bottom - item.bottom();
    }
    offset.y = offset.y.clamp(-scroll.max_offset().y, px(0.0));
    scroll.set_offset(offset);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PaletteEntry {
    Commands,
    Direct,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DismissTarget {
    Close,
    PickerParent,
    CommandsFromChats,
    CommandsFromResume,
    CommandsFromOptions(OptionMenu),
    Resume,
}

pub(super) struct CommandPaletteUi {
    search: Entity<TextInput>,
    entry: Option<PaletteEntry>,
    picker: Option<PalettePicker>,
    focus_generation: u64,
    previous_focus: Option<FocusHandle>,
    view: CommandPaletteView,
    commands_query: String,
    resume_query: String,
    results: Vec<CommandPaletteItem>,
    chat_list: ListState,
    chat_scrollbar: Rc<ScrollbarState>,
    message_searches: QueryCache<String, Vec<crate::persistence::SessionMessageMatch>>,
    active_message_query: Option<String>,
    message_matches_query: Option<String>,
    message_matches: HashMap<Uuid, crate::persistence::SessionMessageMatch>,
    message_search_pending: bool,
    worktrees: worktrees::WorktreeList,
    provider_sessions: Vec<ProviderSessionSummary>,
    resume_provider: ProviderKind,
    provider_sessions_pending: bool,
    provider_session_import: Option<ProviderResumeCursor>,
    provider_session_error: Option<String>,
    provider_session_generation: u64,
    selected: usize,
    scroll: ScrollHandle,
    matcher: Matcher,
}

impl CommandPaletteUi {
    pub(super) fn new(search: Entity<TextInput>) -> Self {
        Self {
            search,
            entry: None,
            picker: None,
            focus_generation: 0,
            previous_focus: None,
            view: CommandPaletteView::Commands,
            commands_query: String::new(),
            resume_query: String::new(),
            results: Vec::new(),
            chat_list: ListState::new(0, ListAlignment::Top, px(100.0)),
            chat_scrollbar: ScrollbarState::new(),
            message_searches: QueryCache::new(MESSAGE_SEARCH_CACHE_CAPACITY),
            active_message_query: None,
            message_matches_query: None,
            message_matches: HashMap::new(),
            message_search_pending: false,
            worktrees: worktrees::WorktreeList::new(),
            provider_sessions: Vec::new(),
            resume_provider: ProviderKind::default(),
            provider_sessions_pending: false,
            provider_session_import: None,
            provider_session_error: None,
            provider_session_generation: 0,
            selected: 0,
            scroll: ScrollHandle::new(),
            matcher: crate::composer_complete::matcher(),
        }
    }

    fn can_enter_submenu(&self, cx: &App) -> bool {
        let input = self.search.read(cx);
        input.selected_range().is_empty()
            && input.cursor() == input.content().len()
            && self
                .results
                .get(self.selected)
                .is_some_and(|item| item.action.has_submenu())
    }

    fn can_go_back(&self, cx: &mut App) -> bool {
        if !self.search.read(cx).content().is_empty() {
            cx.propagate();
            return false;
        }
        !matches!(
            self.view,
            CommandPaletteView::Commands | CommandPaletteView::Rename(_)
        )
    }

    pub(super) fn showing_picker(&self, picker: PalettePicker) -> bool {
        self.is_open() && self.picker == Some(picker)
    }

    pub(super) fn showing_options(&self, menu: OptionMenu) -> bool {
        self.is_open() && self.picker.is_none() && self.view == CommandPaletteView::Options(menu)
    }

    pub(super) fn is_open(&self) -> bool {
        self.entry.is_some()
    }

    /// Only a visit through the command list gives a subpanel a way back to it.
    fn dismiss_target(&self) -> DismissTarget {
        match (self.entry, self.picker, self.view) {
            (Some(_), None, CommandPaletteView::ResumeProviders) => DismissTarget::Resume,
            (Some(PaletteEntry::Commands), Some(_), _) => DismissTarget::PickerParent,
            (Some(PaletteEntry::Commands), None, CommandPaletteView::Chats) => {
                DismissTarget::CommandsFromChats
            }
            (Some(PaletteEntry::Commands), None, CommandPaletteView::Resume) => {
                DismissTarget::CommandsFromResume
            }
            (Some(PaletteEntry::Commands), None, CommandPaletteView::Options(menu)) => {
                DismissTarget::CommandsFromOptions(menu)
            }
            _ => DismissTarget::Close,
        }
    }

    fn clear_root_query(&self, cx: &mut App) -> bool {
        if self.view != CommandPaletteView::Commands
            || self.picker.is_some()
            || self.search.read(cx).content().is_empty()
        {
            return false;
        }
        self.search.update(cx, |input, cx| input.clear(cx));
        true
    }
}

impl Michelle {
    pub(super) fn open_resume_picker_action(
        &mut self,
        _: &OpenResumePicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_palette.is_open() {
            self.open_command_palette(
                PaletteEntry::Direct,
                CommandPaletteView::Commands,
                window,
                cx,
            );
        }
        if self.command_palette.picker.is_some() {
            self.leave_palette_picker(window, cx);
        }
        self.open_command_palette_resume_view(None, cx);
    }

    pub(super) fn toggle_command_palette_action(
        &mut self,
        _: &ToggleCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_palette_view(CommandPaletteView::Commands, window, cx);
    }

    pub(super) fn toggle_chat_search_action(
        &mut self,
        _: &crate::ToggleChatSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_palette_view(CommandPaletteView::Chats, window, cx);
    }

    fn toggle_palette_view(
        &mut self,
        view: CommandPaletteView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette.is_open() {
            let same = self.command_palette.view == view && self.command_palette.picker.is_none();
            self.close_command_palette(window, cx);
            if same {
                return;
            }
        }
        let entry = if view == CommandPaletteView::Commands {
            PaletteEntry::Commands
        } else {
            PaletteEntry::Direct
        };
        self.open_command_palette(entry, view, window, cx);
    }

    fn open_composer_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_command_palette(
            PaletteEntry::Direct,
            CommandPaletteView::Commands,
            window,
            cx,
        );
        self.command_palette.previous_focus = Some(self.composer_focus(cx));
    }

    fn open_command_palette(
        &mut self,
        entry: PaletteEntry,
        view: CommandPaletteView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open_menus = self
            .shell_ui
            .menus
            .borrow()
            .values()
            .filter(|menu| menu.is_open())
            .cloned()
            .collect::<Vec<_>>();
        // A focused picker input disappears when its menu closes. Restore to a
        // durable surface instead of remembering that soon-detached handle.
        self.command_palette.previous_focus = if open_menus.is_empty() {
            window.focused(cx)
        } else {
            Some(self.composer_focus(cx))
        };

        self.command_palette.entry = Some(entry);
        self.command_palette.commands_query.clear();
        self.command_palette.resume_query.clear();
        self.command_palette.view = view;
        self.command_palette.focus_generation =
            self.command_palette.focus_generation.wrapping_add(1);
        self.command_palette.message_searches.clear();
        self.command_palette.active_message_query = None;
        self.command_palette.message_matches_query = None;
        self.command_palette.message_matches.clear();
        self.command_palette.message_search_pending = false;
        self.command_palette.provider_sessions.clear();
        self.command_palette.provider_sessions_pending = false;
        self.command_palette.provider_session_import = None;
        self.command_palette.provider_session_error = None;
        self.command_palette.provider_session_generation = self
            .command_palette
            .provider_session_generation
            .wrapping_add(1);
        let focus_generation = self.command_palette.focus_generation;
        self.command_palette.search.update(cx, |input, cx| {
            input.set_placeholder(view.placeholder(&self.state), cx);
            input.clear(cx);
        });
        self.refresh_command_palette_results("", false, cx);

        // Closing an open GPUI menu can call its toggle observers back into
        // this entity, so release this action listener's mutable borrow first.
        if !open_menus.is_empty() {
            window.defer(cx, move |window, cx| {
                for menu in open_menus {
                    menu.close(window, cx);
                }
            });
        }

        // The palette is deferred onto GPUI's overlay plane. Wait for that
        // subtree to join the dispatch tree before handing focus to its input.
        let focus = self.command_palette.search.read(cx).focus();
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let mut should_focus = false;
                let _ = weak.update(cx, |this, _| {
                    should_focus = this.command_palette.is_open()
                        && this.command_palette.picker.is_none()
                        && this.command_palette.focus_generation == focus_generation;
                });
                if should_focus {
                    window.focus(&focus, cx);
                }
            });
        });
        cx.notify();
    }

    pub(super) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.command_palette.is_open() {
            return;
        }
        self.command_palette.entry = None;
        self.command_palette.picker = None;
        self.command_palette.focus_generation =
            self.command_palette.focus_generation.wrapping_add(1);
        self.command_palette.active_message_query = None;
        self.command_palette.message_search_pending = false;
        self.command_palette.provider_sessions_pending = false;
        self.command_palette.provider_session_import = None;
        self.command_palette.provider_session_generation = self
            .command_palette
            .provider_session_generation
            .wrapping_add(1);
        if let Some(previous_focus) = self.command_palette.previous_focus.take() {
            window.focus(&previous_focus, cx);
        }
        cx.notify();
    }

    fn leave_command_palette_resume_view(&mut self, cx: &mut Context<Self>) {
        self.command_palette.view = CommandPaletteView::Commands;
        self.command_palette.provider_sessions.clear();
        self.command_palette.provider_sessions_pending = false;
        self.command_palette.provider_session_import = None;
        self.command_palette.provider_session_error = None;
        self.command_palette.provider_session_generation = self
            .command_palette
            .provider_session_generation
            .wrapping_add(1);
        let query = std::mem::take(&mut self.command_palette.commands_query);
        self.restore_palette_selection(query, PaletteAction::Resume, cx);
    }

    fn restore_palette_selection(
        &mut self,
        query: String,
        action: PaletteAction,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self.command_palette.view.placeholder(&self.state);
        let changed = self.command_palette.search.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
            let changed = input.content() != query;
            if changed {
                input.set_content(query.clone(), cx);
            }
            changed
        });
        if !changed {
            self.refresh_command_palette_results(&query, false, cx);
        }
        self.defer_palette_selection(action, cx);
    }

    fn defer_palette_selection(&self, action: PaletteAction, cx: &mut Context<Self>) {
        // Setting the query emits Edited, which resets the cursor. Restore it
        // after that subscription runs, using the action's new filtered index.
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(index) = this
                    .command_palette
                    .results
                    .iter()
                    .position(|row| row.action == action)
                {
                    this.command_palette.selected = index;
                    this.scroll_to_palette_selection();
                }
                cx.notify();
            });
        });
    }

    pub(super) fn dismiss_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.command_palette.dismiss_target() {
            DismissTarget::Close => self.close_command_palette(window, cx),
            DismissTarget::PickerParent => self.leave_palette_picker(window, cx),
            DismissTarget::CommandsFromChats => {
                self.command_palette.active_message_query = None;
                self.command_palette.message_search_pending = false;
                self.command_palette.view = CommandPaletteView::Commands;
                let query = std::mem::take(&mut self.command_palette.commands_query);
                self.restore_palette_selection(query, PaletteAction::Chats, cx);
            }
            DismissTarget::CommandsFromResume => self.leave_command_palette_resume_view(cx),
            DismissTarget::CommandsFromOptions(menu) => {
                self.command_palette.view = CommandPaletteView::Commands;
                let query = std::mem::take(&mut self.command_palette.commands_query);
                self.restore_palette_selection(query, PaletteAction::Options(menu), cx);
            }
            DismissTarget::Resume => {
                self.command_palette.view = CommandPaletteView::Resume;
                let query = std::mem::take(&mut self.command_palette.resume_query);
                self.restore_palette_selection(query, PaletteAction::ChooseResumeProvider, cx);
            }
        }
    }

    pub(super) fn refresh_command_palette_localized_text(&mut self, cx: &mut Context<Self>) {
        let placeholder = self.command_palette.view.placeholder(&self.state);
        self.command_palette
            .search
            .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        if self.command_palette.is_open() {
            let query = self.command_palette.search.read(cx).content().to_owned();
            self.refresh_command_palette_results(&query, true, cx);
        }
    }

    /// Git discovery can finish after the user has already opened the palette.
    pub(super) fn refresh_branch_command(&mut self, cx: &mut Context<Self>) {
        if self.command_palette.is_open()
            && self.command_palette.view == CommandPaletteView::Commands
        {
            let query = self.command_palette.search.read(cx).content().to_owned();
            self.refresh_command_palette_results(&query, true, cx);
        }
    }

    fn command_palette_commands(&self) -> Vec<CommandPaletteItem> {
        let mut order = 0usize;
        let mut next = || {
            let current = order;
            order += 1;
            current
        };
        let mut commands = vec![
            CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.search_chats"),
                "bubble.left",
                Some("⌘K"),
                PaletteAction::Chats,
                "search recent active chats switch session conversation недавние активные чаты поиск",
                next(),
            ),
            CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.new_task"),
                "pencil",
                Some("⌘N"),
                PaletteAction::NewTask,
                "new task session chat conversation start",
                next(),
            ),
            CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.resume"),
                "arrow.clockwise",
                None,
                PaletteAction::Resume,
                "resume continue restore import external terminal cli session conversation",
                next(),
            ),
            CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.open_project"),
                "folder",
                Some("⌘O"),
                PaletteAction::OpenProject,
                "open add folder project repository repo",
                next(),
            ),
        ];

        if self.can_choose_project() {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.choose_project"),
                "folder.fill",
                super::render::project_picker_shortcut_available(
                    self.selected_session(),
                    self.selected_project(),
                )
                .then_some("⌥⌘P"),
                PaletteAction::Picker(PalettePicker::Projects),
                "choose switch select existing project folder выбрать сменить проект папка",
                next(),
            ));
        }

        let can_choose_model = self
            .selected_session()
            .is_some_and(|session| session.can_choose_model(session.provider));
        if can_choose_model {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.choose_model"),
                "cpu",
                Some("⌘/"),
                PaletteAction::Picker(PalettePicker::Models),
                "choose change select model provider agent",
                next(),
            ));
        }

        if self.can_configure_model_traits() {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.model_reasoning"),
                "brain",
                Some("⌥⌘/"),
                PaletteAction::Options(OptionMenu::Reasoning),
                "model reasoning thinking effort settings service tier context window",
                next(),
            ));
        }

        if let Some(session) = self.selected_session() {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.choose_mode"),
                session.runtime_mode.icon(),
                None,
                PaletteAction::Options(OptionMenu::Mode),
                "choose change mode access permissions approval",
                next(),
            ));
        }

        if self.can_configure_workspace() {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.choose_workspace"),
                "folder.fill",
                Some("⌃⌘W"),
                PaletteAction::Options(OptionMenu::Workspace),
                "choose change workspace local worktree рабочая папка воркспейс",
                next(),
            ));
        }

        if self.can_choose_branch() {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("command_palette.choose_branch"),
                "arrow.triangle.branch",
                Some("⌃⌘B"),
                PaletteAction::Picker(PalettePicker::Branches),
                "choose change switch checkout create git branch base ветка создать переключить",
                next(),
            ));
        }

        commands.push(CommandPaletteItem::command(
            PaletteSection::Commands,
            tr!("menu.focus_composer"),
            "pencil",
            Some("⌘L"),
            PaletteAction::FocusComposer,
            "focus composer prompt input message",
            next(),
        ));
        commands.push(CommandPaletteItem::command(
            PaletteSection::Commands,
            tr!("menu.open_terminal"),
            "terminal",
            Some("⌃`"),
            PaletteAction::OpenTerminal,
            "open focus new terminal shell console tab",
            next(),
        ));
        for identifier in PaletteIdentifier::ALL {
            if identifier.value(self.selected_session()).is_some() {
                commands.push(CommandPaletteItem::command(
                    PaletteSection::Commands,
                    identifier.label(),
                    "doc.on.doc",
                    None,
                    PaletteAction::CopyIdentifier(identifier),
                    identifier.keywords(),
                    next(),
                ));
            }
        }
        if self.usage_meter_available() {
            commands.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!("menu.toggle_usage_panel"),
                "command",
                Some("⌘U"),
                PaletteAction::ToggleUsage,
                "toggle usage limits rate quota panel",
                next(),
            ));
        }
        commands.push(CommandPaletteItem::command(
            PaletteSection::Commands,
            tr!("command_palette.collapse_sidebar_groups"),
            "command",
            None,
            PaletteAction::CollapseSidebarGroups,
            "collapse close fold all sidebar groups projects dates history",
            next(),
        ));
        commands.extend([
            CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!(if self.shell_ui.sidebar_visible {
                    "command_palette.hide_sidebar"
                } else {
                    "command_palette.show_sidebar"
                }),
                "sidebar.left",
                Some("⌘B"),
                PaletteAction::ToggleSidebar,
                "toggle show hide left sidebar history tasks",
                next(),
            ),
            CommandPaletteItem::command(
                PaletteSection::Commands,
                tr!(if self.shell_ui.right_panel_visible {
                    "command_palette.hide_right_panel"
                } else {
                    "command_palette.show_right_panel"
                }),
                "sidebar.right",
                Some("⇧⌘B"),
                PaletteAction::ToggleRightPanel,
                "toggle show hide right panel files diff terminal",
                next(),
            ),
        ]);

        for (page, label_key, icon) in super::settings::visible_settings_pages() {
            let keywords = match page {
                SettingsPage::General => {
                    "settings preferences general local privacy updates daemon server remote web network origin token port"
                }
                SettingsPage::Appearance => {
                    "settings preferences appearance theme language light dark"
                }
                SettingsPage::Providers => "settings preferences providers agents models cli",
                SettingsPage::Skills => {
                    "settings preferences skills library create disable agent skill"
                }
                SettingsPage::Usage => "settings preferences usage tokens cost history",
                SettingsPage::ComputerUse => {
                    "settings preferences computer use accessibility screen recording"
                }
            };
            let mut item = CommandPaletteItem::command(
                PaletteSection::Settings,
                tr!(label_key),
                icon,
                (page == SettingsPage::General).then_some("⌘,"),
                PaletteAction::OpenSettings(page),
                keywords,
                next(),
            );
            if page == SettingsPage::General {
                item.search_text.push(' ');
                item.search_text.push_str(&tr!("settings.daemon"));
            }
            commands.push(item);
        }
        commands
    }

    fn command_palette_resume_candidates(&self) -> Vec<CommandPaletteItem> {
        let now = unix_time();
        self.command_palette
            .provider_sessions
            .iter()
            .filter(|native| {
                !self.state.sessions.iter().any(|session| {
                    session.provider_cursor.as_ref().is_some_and(|cursor| {
                        cursor.provider() == native.provider()
                            && cursor.native_id() == native.cursor.native_id()
                    })
                })
            })
            .enumerate()
            .map(|(order, native)| {
                let provider = native.provider();
                let age = super::sidebar::format_time_ago(now.saturating_sub(native.updated_at));
                let path = native.cwd.to_string_lossy();
                CommandPaletteItem {
                    section: PaletteSection::Sessions,
                    label: native.title.clone(),
                    detail: Some(format!("{} · {} · {age}", provider.short_name(), path)),
                    icon: PaletteIcon::Provider(provider),
                    shortcut: None,
                    action: PaletteAction::ResumeProviderSession(native.clone()),
                    content_match: None,
                    search_text: format!(
                        "{} {} {} {} {} resume continue terminal cli session conversation",
                        native.title,
                        path,
                        provider.short_name(),
                        provider.display_name(),
                        native.cursor.native_id(),
                    ),
                    order,
                    recency: native.updated_at,
                }
            })
            .collect()
    }

    fn command_palette_resume_provider_selector(&self) -> CommandPaletteItem {
        let provider = self.command_palette.resume_provider;
        CommandPaletteItem {
            section: PaletteSection::Providers,
            label: provider.display_name().to_owned(),
            detail: Some(tr!("command_palette.change_provider")),
            icon: PaletteIcon::Provider(provider),
            shortcut: None,
            action: PaletteAction::ChooseResumeProvider,
            content_match: None,
            search_text: format!(
                "{} {} change select provider agent cli",
                provider.short_name(),
                provider.display_name()
            ),
            order: 0,
            recency: u64::MAX,
        }
    }

    fn command_palette_resume_provider_candidates(&self) -> Vec<CommandPaletteItem> {
        ProviderKind::ALL
            .into_iter()
            .filter(|provider| {
                *provider == self.command_palette.resume_provider
                    || !self.state.disabled_providers.contains(provider)
            })
            .enumerate()
            .map(|(order, provider)| CommandPaletteItem {
                section: PaletteSection::Providers,
                label: provider.display_name().to_owned(),
                detail: (provider == self.command_palette.resume_provider)
                    .then(|| tr!("command_palette.current_provider")),
                icon: PaletteIcon::Provider(provider),
                shortcut: None,
                action: PaletteAction::SelectResumeProvider(provider),
                content_match: None,
                search_text: format!(
                    "{} {} provider agent cli terminal session",
                    provider.short_name(),
                    provider.display_name()
                ),
                order,
                recency: 0,
            })
            .collect()
    }

    fn refresh_command_palette_resume_results(&mut self, query: &str, preserve_selection: bool) {
        let query = query.trim();
        let selected_action = preserve_selection.then(|| {
            self.command_palette
                .results
                .get(self.command_palette.selected)
                .map(|item| item.action.clone())
        });
        let mut candidates = self.command_palette_resume_candidates();
        if query.is_empty() {
            candidates.sort_by(|a, b| b.recency.cmp(&a.recency).then(a.order.cmp(&b.order)));
            candidates.truncate(MAX_RESUME_RESULTS);
            self.command_palette.results = candidates;
        } else {
            let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
            let mut utf32 = Vec::new();
            let mut scored = candidates
                .into_iter()
                .filter_map(|item| {
                    pattern
                        .score(
                            Utf32Str::new(&item.search_text, &mut utf32),
                            &mut self.command_palette.matcher,
                        )
                        .map(|score| ScoredPaletteItem { score, item })
                })
                .collect::<Vec<_>>();
            scored.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then(b.item.recency.cmp(&a.item.recency))
                    .then(a.item.order.cmp(&b.item.order))
            });
            scored.truncate(MAX_RESUME_RESULTS);
            self.command_palette.results = scored.into_iter().map(|scored| scored.item).collect();
        }
        let provider_selector = self.command_palette_resume_provider_selector();
        self.command_palette.results.insert(0, provider_selector);
        self.command_palette.selected = selected_action
            .flatten()
            .and_then(|action| {
                self.command_palette
                    .results
                    .iter()
                    .position(|item| item.action == action)
            })
            .unwrap_or_else(|| usize::from(self.command_palette.results.len() > 1));
        self.scroll_to_palette_selection();
    }

    fn refresh_palette_choices(
        &mut self,
        mut candidates: Vec<CommandPaletteItem>,
        query: &str,
        preserve_selection: bool,
    ) {
        let selected_action = preserve_selection.then(|| {
            self.command_palette
                .results
                .get(self.command_palette.selected)
                .map(|item| item.action.clone())
        });
        let query = query.trim();
        if !query.is_empty() {
            let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
            let mut utf32 = Vec::new();
            let mut scored = candidates
                .into_iter()
                .filter_map(|item| {
                    pattern
                        .score(
                            Utf32Str::new(&item.search_text, &mut utf32),
                            &mut self.command_palette.matcher,
                        )
                        .map(|score| ScoredPaletteItem { score, item })
                })
                .collect::<Vec<_>>();
            scored.sort_by(|left, right| {
                left.item
                    .section
                    .cmp(&right.item.section)
                    .then(right.score.cmp(&left.score))
                    .then(left.item.order.cmp(&right.item.order))
            });
            candidates = scored.into_iter().map(|scored| scored.item).collect();
        }
        if self.command_palette.view == CommandPaletteView::Options(OptionMenu::Workspace)
            && !query.is_empty()
        {
            self.offer_named_worktree(query, &mut candidates);
        }
        self.command_palette.results = candidates;
        self.command_palette.selected = selected_action
            .flatten()
            .and_then(|action| {
                self.command_palette
                    .results
                    .iter()
                    .position(|item| item.action == action)
            })
            .or_else(|| {
                self.command_palette.results.iter().position(|item| {
                    matches!(item.icon, PaletteIcon::Choice(true)) && query.is_empty()
                        || item.action
                            == PaletteAction::SelectResumeProvider(
                                self.command_palette.resume_provider,
                            )
                })
            })
            .unwrap_or(0);
        if self.command_palette.view == CommandPaletteView::Options(OptionMenu::Workspace) {
            self.command_palette.worktrees.failed = self.project_worktrees.visible.failed;
            self.command_palette
                .worktrees
                .update(&self.command_palette.results, self.command_palette.selected);
        } else {
            self.scroll_to_palette_selection();
        }
    }

    fn refresh_command_palette_results(
        &mut self,
        query: &str,
        preserve_selection: bool,
        _cx: &App,
    ) {
        match self.command_palette.view {
            CommandPaletteView::Rename(target) => {
                self.command_palette.results = vec![target.choice(query)];
                self.command_palette.selected = 0;
                self.command_palette
                    .scroll
                    .set_offset(gpui::Point::default());
            }
            CommandPaletteView::Resume => {
                self.refresh_command_palette_resume_results(query, preserve_selection);
            }
            CommandPaletteView::ResumeProviders => {
                self.refresh_palette_choices(
                    self.command_palette_resume_provider_candidates(),
                    query,
                    preserve_selection,
                );
            }
            CommandPaletteView::Options(menu) => {
                self.refresh_palette_choices(self.palette_options(menu), query, preserve_selection);
            }
            CommandPaletteView::Commands => {
                self.refresh_palette_choices(
                    self.command_palette_commands(),
                    query,
                    preserve_selection,
                );
            }
            CommandPaletteView::Chats => {
                self.refresh_chat_results(query.trim(), preserve_selection)
            }
        }
    }

    fn scroll_to_palette_selection(&self) {
        let palette = &self.command_palette;
        if palette.selected == 0 {
            // Revealing the first row alone can leave its padding and heading scrolled away.
            palette.scroll.set_offset(gpui::Point::default());
        }
        palette
            .scroll
            .scroll_to_item(self.command_palette_scroll_index(palette.selected));
    }

    fn command_palette_scroll_index(&self, selected: usize) -> usize {
        let mut headers = 0;
        let mut previous = None;
        for item in self.command_palette.results.iter().take(selected + 1) {
            if previous != Some(item.section) {
                if item.section.has_header() {
                    headers += 1;
                }
                previous = Some(item.section);
            }
        }
        selected + headers
    }

    fn move_command_palette_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.command_palette.results.len();
        let Some(next) = next_selection_index(self.command_palette.selected, len, delta) else {
            return;
        };
        self.command_palette.selected = next;
        if self.command_palette.view == CommandPaletteView::Chats {
            self.command_palette.chat_list.scroll_to_reveal_item(next);
        } else if self.command_palette.view == CommandPaletteView::Options(OptionMenu::Workspace) {
            self.command_palette.worktrees.reveal(next);
        } else {
            reveal_command_palette_item(
                &self.command_palette.scroll,
                self.command_palette_scroll_index(next),
            );
        }
        cx.notify();
    }

    fn set_command_palette_selection(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.command_palette.results.len() && self.command_palette.selected != index {
            self.command_palette.selected = index;
            cx.notify();
        }
    }

    fn default_resume_provider(&self) -> ProviderKind {
        self.selected_session()
            .map(|session| session.provider)
            .or_else(|| {
                ProviderKind::ALL
                    .into_iter()
                    .find(|provider| !self.state.disabled_providers.contains(provider))
            })
            .unwrap_or_default()
    }

    fn open_command_palette_resume_provider_view(&mut self, cx: &mut Context<Self>) {
        self.command_palette.resume_query =
            self.command_palette.search.read(cx).content().to_owned();
        self.command_palette.view = CommandPaletteView::ResumeProviders;
        self.command_palette.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("command_palette.resume_provider_placeholder"), cx);
            input.clear(cx);
        });
        self.refresh_command_palette_results("", false, cx);
        cx.notify();
    }

    fn save_command_palette_query(&mut self, cx: &App) {
        if self.command_palette.view == CommandPaletteView::Commands {
            self.command_palette.commands_query =
                self.command_palette.search.read(cx).content().to_owned();
        }
        self.command_palette.active_message_query = None;
        self.command_palette.message_search_pending = false;
    }

    fn open_command_palette_resume_view(
        &mut self,
        provider: Option<ProviderKind>,
        cx: &mut Context<Self>,
    ) {
        self.save_command_palette_query(cx);
        let provider = provider.unwrap_or_else(|| self.default_resume_provider());
        self.command_palette.view = CommandPaletteView::Resume;
        self.command_palette.resume_provider = provider;
        self.command_palette.provider_sessions.clear();
        self.command_palette.provider_sessions_pending = true;
        self.command_palette.provider_session_import = None;
        self.command_palette.provider_session_error = None;
        self.command_palette.provider_session_generation = self
            .command_palette
            .provider_session_generation
            .wrapping_add(1);
        let generation = self.command_palette.provider_session_generation;
        self.command_palette.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("command_palette.resume_placeholder"), cx);
            input.clear(cx);
        });
        self.refresh_command_palette_results("", false, cx);
        cx.notify();

        let fetch = self
            .store
            .provider_sessions(provider, PROVIDER_SESSION_CATALOG_LIMIT);
        cx.spawn(async move |michelle, cx| {
            let result = cx.background_executor().spawn(async move { fetch() }).await;
            let _ = michelle.update(cx, |michelle, cx| {
                if !michelle.command_palette.is_open()
                    || michelle.command_palette.provider_session_generation != generation
                    || michelle.command_palette.resume_provider != provider
                {
                    return;
                }
                michelle.command_palette.provider_sessions_pending = false;
                match result {
                    Ok(sessions) => {
                        michelle.command_palette.provider_sessions = sessions;
                        michelle.command_palette.provider_session_error = None;
                    }
                    Err(error) => {
                        michelle.command_palette.provider_sessions.clear();
                        michelle.command_palette.provider_session_error = Some(error.to_string());
                    }
                }
                if michelle.command_palette.view == CommandPaletteView::Resume {
                    let query = michelle
                        .command_palette
                        .search
                        .read(cx)
                        .content()
                        .to_owned();
                    michelle.refresh_command_palette_results(&query, false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_provider_session(
        &mut self,
        summary: ProviderSessionSummary,
        history: ProviderSessionHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session_id) = self
            .state
            .sessions
            .iter()
            .find(|session| {
                session
                    .provider_cursor
                    .as_ref()
                    .is_some_and(|cursor| same_provider_session(cursor, &summary.cursor))
            })
            .map(|session| session.id)
        {
            self.close_command_palette(window, cx);
            self.select_session(session_id, cx);
            let focus = self.composer_focus(cx);
            window.focus(&focus, cx);
            return;
        }

        let project_id = if let Some(project) = self
            .state
            .projects
            .iter()
            .find(|project| project.path == summary.cwd)
        {
            project.id
        } else {
            let project = Project::from_path(summary.cwd.clone());
            let project_id = project.id;
            self.state.projects.push(project);
            project_id
        };
        let provider = summary.provider();
        let runtime_mode = self
            .selected_session()
            .map(|session| session.runtime_mode)
            .unwrap_or(self.state.last_runtime_mode);
        let now = unix_time();
        let created_at = if summary.created_at == 0 {
            now
        } else {
            summary.created_at
        };
        let updated_at = summary.updated_at.max(created_at);
        let has_history = !history.messages.is_empty() || !history.turns.is_empty();
        let mut session = AgentSession::new(project_id, provider);
        session.runtime_mode = runtime_mode;
        session.auto_title = Some(summary.title);
        session.provider_cursor = Some(summary.cursor);
        session.created_at = created_at;
        session.updated_at = updated_at;
        session.last_reply_at = has_history.then_some(updated_at);
        session.messages = history.messages;
        session.turns = history.turns;
        let session_id = session.id;
        self.state.push_session(session);

        self.close_command_palette(window, cx);
        self.select_session(session_id, cx);
        let focus = self.composer_focus(cx);
        window.focus(&focus, cx);
    }

    fn load_command_palette_provider_session(
        &mut self,
        summary: ProviderSessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette.provider_session_import.is_some() {
            return;
        }
        if let Some(session_id) = self
            .state
            .sessions
            .iter()
            .find(|session| {
                session
                    .provider_cursor
                    .as_ref()
                    .is_some_and(|cursor| same_provider_session(cursor, &summary.cursor))
            })
            .map(|session| session.id)
        {
            self.close_command_palette(window, cx);
            self.select_session(session_id, cx);
            let focus = self.composer_focus(cx);
            window.focus(&focus, cx);
            return;
        }

        self.command_palette.provider_session_import = Some(summary.cursor.clone());
        self.command_palette.provider_session_error = None;
        self.command_palette.provider_session_generation = self
            .command_palette
            .provider_session_generation
            .wrapping_add(1);
        let generation = self.command_palette.provider_session_generation;
        let cursor = summary.cursor.clone();
        let fetch = self
            .store
            .provider_session_history(cursor.clone(), summary.cwd.clone());
        let window_handle = window.window_handle();
        cx.notify();

        cx.spawn(async move |michelle, cx| {
            let result = cx.background_executor().spawn(async move { fetch() }).await;
            let update = michelle.update(cx, |michelle, cx| {
                if !michelle.command_palette.is_open()
                    || michelle.command_palette.view != CommandPaletteView::Resume
                    || michelle.command_palette.provider_session_generation != generation
                    || michelle
                        .command_palette
                        .provider_session_import
                        .as_ref()
                        .is_none_or(|pending| !same_provider_session(pending, &cursor))
                {
                    return None;
                }
                match result {
                    Ok(history) => Some((summary, history)),
                    Err(error) => {
                        let error = error.to_string();
                        michelle.command_palette.provider_session_import = None;
                        michelle.command_palette.provider_session_error = Some(error.clone());
                        michelle.show_toast(tr!("command_palette.resume_failed", error = error));
                        cx.notify();
                        None
                    }
                }
            });
            let Ok(Some((summary, history))) = update else {
                return;
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = michelle.update(cx, |michelle, cx| {
                    if michelle.command_palette.is_open()
                        && michelle.command_palette.view == CommandPaletteView::Resume
                        && michelle.command_palette.provider_session_generation == generation
                    {
                        michelle.import_provider_session(summary, history, window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn toggle_palette_picker(
        &mut self,
        picker: PalettePicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette.showing_picker(picker) {
            self.dismiss_command_palette(window, cx);
            return;
        }
        if picker == PalettePicker::Projects && !self.can_choose_project() {
            return;
        }
        if picker == PalettePicker::Branches && !self.can_choose_branch() {
            return;
        }
        if !self.command_palette.is_open() {
            self.open_composer_palette(window, cx);
        }
        self.command_palette.picker = Some(picker);
        match picker {
            PalettePicker::Projects => self.prepare_project_picker(window, cx),
            PalettePicker::Models => self.prepare_model_picker(window, cx),
            PalettePicker::Branches => self.prepare_branch_picker(window, cx),
        }
        cx.notify();
    }

    fn leave_palette_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command_palette.picker = None;
        let focus = self.command_palette.search.read(cx).focus();
        crate::ui::focus_dialog_input(window, cx, focus, |this, _| {
            this.command_palette.is_open() && this.command_palette.picker.is_none()
        });
        cx.notify();
    }

    fn execute_command_palette_selection(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = index.unwrap_or(self.command_palette.selected);
        let Some(action) = self
            .command_palette
            .results
            .get(index)
            .map(|item| item.action.clone())
        else {
            return;
        };

        match action {
            PaletteAction::Picker(picker) => {
                self.command_palette.selected = index;
                self.toggle_palette_picker(picker, window, cx);
                return;
            }
            PaletteAction::Chats => {
                self.save_command_palette_query(cx);
                self.command_palette.view = CommandPaletteView::Chats;
                self.command_palette.message_searches.clear();
                self.command_palette.message_matches.clear();
                self.command_palette.message_matches_query = None;
                self.command_palette.search.update(cx, |input, cx| {
                    input.set_placeholder(CommandPaletteView::Chats.placeholder(&self.state), cx);
                    input.clear(cx);
                });
                self.refresh_chat_results("", false);
                cx.notify();
                return;
            }
            PaletteAction::Options(menu) => {
                self.open_palette_options(menu, cx);
                return;
            }
            PaletteAction::Resume => {
                self.open_command_palette_resume_view(None, cx);
                return;
            }
            PaletteAction::ChooseResumeProvider => {
                self.open_command_palette_resume_provider_view(cx);
                return;
            }
            PaletteAction::SelectResumeProvider(provider) => {
                self.open_command_palette_resume_view(Some(provider), cx);
                return;
            }
            PaletteAction::ResumeProviderSession(summary) => {
                self.load_command_palette_provider_session(summary, window, cx);
                return;
            }
            _ => {}
        }

        self.close_command_palette(window, cx);
        match action {
            PaletteAction::Rename(target, name) => self.confirm_rename(target, &name),
            PaletteAction::SetWorkspace(session_id, workspace) => {
                if self.state.selected_session == Some(session_id) && self.can_configure_workspace()
                {
                    self.select_workspace(workspace, cx);
                }
            }
            PaletteAction::SetMode(session_id, mode) => {
                if self.state.selected_session == Some(session_id) {
                    self.set_runtime_mode(mode, cx);
                }
            }
            PaletteAction::SetTrait(session_id, kind, id) => {
                if self.state.selected_session == Some(session_id)
                    && self
                        .model_trait_choices()
                        .iter()
                        .any(|option| option.kind == kind && option.id == id)
                {
                    self.apply_model_trait(kind, id, cx);
                }
            }
            PaletteAction::NewTask => self.new_session_action(&NewSession, window, cx),
            PaletteAction::OpenProject => self.new_project_action(&NewProject, window, cx),
            PaletteAction::FocusComposer => self.focus_composer_action(&FocusComposer, window, cx),
            PaletteAction::OpenTerminal => self.open_terminal_action(&OpenTerminal, window, cx),
            PaletteAction::CopyIdentifier(identifier) => {
                if let Some(value) = identifier.value(self.selected_session()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    self.show_success_toast(identifier.copied_message());
                    cx.notify();
                }
            }
            PaletteAction::CollapseSidebarGroups => self.collapse_all_sidebar_groups(cx),
            PaletteAction::ToggleSidebar => self.toggle_sidebar_action(&ToggleSidebar, window, cx),
            PaletteAction::ToggleRightPanel => {
                self.toggle_right_panel_action(&ToggleRightPanel, window, cx)
            }
            PaletteAction::OpenSettings(page) => {
                self.show_settings(Some(page), window, cx);
            }
            PaletteAction::SelectTask(session_id) => {
                self.select_session(session_id, cx);
                let focus = self.composer_focus(cx);
                window.focus(&focus, cx);
            }
            PaletteAction::ToggleUsage => {
                let focus = self.composer_focus(cx);
                window.focus(&focus, cx);
                let weak = cx.entity().downgrade();
                window.on_next_frame(move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.toggle_usage_panel_action(&ToggleUsagePanel, window, cx)
                    });
                });
            }
            PaletteAction::Picker(_)
            | PaletteAction::Chats
            | PaletteAction::Options(_)
            | PaletteAction::Resume
            | PaletteAction::ChooseResumeProvider
            | PaletteAction::SelectResumeProvider(_)
            | PaletteAction::ResumeProviderSession(_) => {
                unreachable!("submenus and resume actions are handled above")
            }
        }
    }

    pub(super) fn render_command_palette(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.command_palette.is_open() {
            return None;
        }
        let viewport_height = f32::from(window.viewport_size().height);
        let top = SearchPalette::window_top(viewport_height);
        let card_max_height = (viewport_height - top - 36.0).clamp(CARD_INSETS, MAX_CARD_HEIGHT);
        let card = match self.command_palette.picker {
            Some(PalettePicker::Projects) => self.render_palette_projects(card_max_height, cx),
            Some(PalettePicker::Branches) => self.render_palette_branches(card_max_height, cx),
            Some(PalettePicker::Models) => crate::ui::menu::child_menu_surface(
                self.model_picker_ui.search.clone(),
                cx.listener(|this, _, window, cx| this.dismiss_command_palette(window, cx)),
            )
            .w_full()
            .max_w(px(SearchPalette::WIDTH))
            .on_action(
                cx.listener(|this, _: &crate::ui::menu::DismissMenu, window, cx| {
                    this.dismiss_command_palette(window, cx);
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.render_palette_models(card_max_height, cx))
            .into_any_element(),
            None => self.render_command_palette_card(card_max_height, window, cx),
        };

        let card = div()
            .relative()
            .w_full()
            .max_w(px(SearchPalette::WIDTH))
            .child(card)
            .when_some(self.palette_scroll(), |card, scroll| {
                card.child(SearchPalette::scroll_divider(
                    Theme::current(cx).border_strong,
                    move || scroll.scrolled(),
                ))
            });
        let layer = command_palette_layer(top)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_command_palette(window, cx)),
            )
            .child(card);
        Some(gpui::deferred(layer).with_priority(3).into_any_element())
    }

    pub(super) fn bind_palette_navigation(
        card: gpui::Stateful<Div>,
        navigate: fn(&mut Self, isize, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        card.key_context("CommandPalette")
            .on_action(cx.listener(Self::toggle_command_palette_action))
            .on_action(cx.listener(Self::toggle_chat_search_action))
            .on_action(cx.listener(move |this, _: &SelectNext, _, cx| navigate(this, 1, cx)))
            .on_action(cx.listener(move |this, _: &SelectPrevious, _, cx| navigate(this, -1, cx)))
            .on_action(
                cx.listener(move |this, _: &SelectFirst, _, cx| navigate(this, isize::MIN, cx)),
            )
            .on_action(
                cx.listener(move |this, _: &SelectLast, _, cx| navigate(this, isize::MAX, cx)),
            )
            .on_action(
                cx.listener(move |this, _: &SelectPageDown, _, cx| navigate(this, PAGE_STEP, cx)),
            )
            .on_action(
                cx.listener(move |this, _: &SelectPageUp, _, cx| navigate(this, -PAGE_STEP, cx)),
            )
    }

    fn render_palette_row(
        &self,
        index: usize,
        search_query: &str,
        window: &Window,
        theme: Theme,
        cx: &Context<Self>,
    ) -> crate::ui::SelectableRow {
        let item = &self.command_palette.results[index];
        let highlighted = index == self.command_palette.selected;
        let text_color = if highlighted {
            theme.menu_selection.foreground
        } else {
            theme.text
        };
        let detail_color = if highlighted {
            text_color
        } else {
            theme.text_tertiary
        };
        let importing = match &item.action {
            PaletteAction::ResumeProviderSession(summary) => self
                .command_palette
                .provider_session_import
                .as_ref()
                .is_some_and(|cursor| same_provider_session(cursor, &summary.cursor)),
            _ => false,
        };
        let mut detail = if importing {
            Some(tr!("command_palette.loading_selected_session"))
        } else {
            item.detail.clone()
        };
        let branch_preview = if item.is_named_worktree() {
            detail.take()
        } else {
            None
        };
        let content_match = item.content_match.clone();
        let content = div()
            .min_w_0()
            .w_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.0))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(7.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TextStyle::BODY)
                            .child(item.label.clone()),
                    )
                    .when_some(detail, |row, detail| {
                        row.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .max_w(gpui::relative(0.42))
                                .text_style(TextStyle::CALL_OUT)
                                .text_color(detail_color)
                                .child(detail),
                        )
                    }),
            )
            .when_some(branch_preview, |column, branch| {
                column.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .text_style(TextStyle::CALL_OUT)
                        .text_color(detail_color)
                        .child(branch),
                )
            })
            .when_some(content_match, |column, matched| {
                column.child(
                    div()
                        .min_w_0()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_style(TextStyle::BODY)
                        .child(palette_content_match_text(
                            &matched,
                            search_query,
                            window,
                            theme,
                            highlighted,
                        )),
                )
            });
        let status = match item.action {
            PaletteAction::SelectTask(id) => self.sidebar_thread_session(id).and_then(|session| {
                presentation::thread_status(
                    session.status,
                    self.notifications.unseen_completions.contains(&id),
                    if highlighted {
                        text_color
                    } else {
                        status_color(&theme, session.status)
                    },
                    if highlighted {
                        text_color
                    } else {
                        theme.accent
                    },
                )
            }),
            _ => None,
        };
        let nested = item.action.has_submenu();
        SearchPalette::row(("command-palette-row", index), content, highlighted, &theme)
            .map(SearchPalette::clip_row)
            .h(px(command_palette_row_height(item)))
            .map(|row| match item.icon {
                PaletteIcon::None => row,
                PaletteIcon::Choice(checked) => row.checkmark_at_start().selected(checked),
                _ if importing => row.leading(motion::spinner(14.0, text_color)),
                PaletteIcon::Asset(path) => row.leading(icon(path, 14.0, text_color)),
                PaletteIcon::Provider(provider) => {
                    row.leading(provider_mark(provider, 14.0, text_color))
                }
            })
            .when_some(
                match item.action {
                    PaletteAction::SetMode(_, mode) => Some(mode),
                    _ => None,
                },
                |row, mode| row.tooltip(Tooltip::text(mode.description())),
            )
            .when(
                nested || item.shortcut.is_some() || status.is_some(),
                |row| {
                    row.trailing(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .text_style(TextStyle::CALL_OUT)
                            .text_color(detail_color)
                            .children(status)
                            .children(item.shortcut)
                            .when(nested, |tail| {
                                tail.child(SearchPalette::submenu_chevron().color(text_color))
                            }),
                    )
                },
            )
            .on_highlight(cx.listener(move |this, _, _, cx| {
                this.set_command_palette_selection(index, cx);
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.execute_command_palette_selection(Some(index), window, cx);
                cx.stop_propagation();
            }))
    }

    fn render_command_palette_card(
        &self,
        card_max_height: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        let selected = self
            .command_palette
            .selected
            .min(self.command_palette.results.len().saturating_sub(1));
        let search_query = self.command_palette.search.read(cx).content();
        let resume_view = self.command_palette.view == CommandPaletteView::Resume;
        let worktrees = (self.command_palette.view
            == CommandPaletteView::Options(OptionMenu::Workspace))
        .then_some(&self.command_palette.worktrees);
        let fixed = worktrees.map_or(self.command_palette.results.len(), |list| list.first);
        let items = &self.command_palette.results[..fixed];
        let available = (card_max_height - CARD_INSETS).max(0.0);

        let result_count = if resume_view {
            items
                .iter()
                .filter(|item| matches!(&item.action, PaletteAction::ResumeProviderSession(_)))
                .count()
        } else {
            self.command_palette.results.len()
        };
        let results_pending = match self.command_palette.view {
            CommandPaletteView::Resume => self.command_palette.provider_sessions_pending,
            CommandPaletteView::Chats => self.command_palette.message_search_pending,
            CommandPaletteView::Commands
            | CommandPaletteView::Rename(_)
            | CommandPaletteView::ResumeProviders
            | CommandPaletteView::Options(_) => false,
        };
        let show_empty_state = should_show_command_palette_empty_state(
            result_count,
            results_pending || worktrees.is_some_and(|list| list.height(available) > 0.0),
        );
        let show_loading_state =
            resume_view && result_count == 0 && self.command_palette.provider_sessions_pending;
        let show_placeholder_state = show_empty_state || show_loading_state;
        let fixed_height = command_palette_results_height(items, show_placeholder_state, available);
        let worktree_height = worktrees.map_or(0.0, |list| list.height(available - fixed_height));
        let results_height = (fixed_height + worktree_height).min(available);
        let card_height = CARD_INSETS + results_height;

        let chat_list = self.command_palette.view == CommandPaletteView::Chats && !items.is_empty();
        let mut results = if chat_list {
            let state = &self.command_palette.chat_list;
            let search_query = search_query.to_owned();
            div()
                .id("active-chats")
                .relative()
                .w_full()
                .map(|body| SearchPalette::viewport(body, results_height))
                .child(
                    list(
                        state.clone(),
                        cx.processor(move |this, index, window, cx| {
                            this.render_palette_row(index, &search_query, window, theme, cx)
                                .into_any_element()
                        }),
                    )
                    .size_full()
                    .pt(px(RESULTS_GAP))
                    .pb(px(SearchPalette::INSET)),
                )
                .child(
                    scrollbar::vertical(state, &self.command_palette.chat_scrollbar)
                        .h(px(results_height)),
                )
        } else if worktrees.is_some() {
            // The worktree list owns scrolling. Keep Local and New worktree fixed.
            div()
                .id("workspace-results")
                .map(|body| SearchPalette::viewport(body, results_height))
                .overflow_hidden()
                .when(!show_placeholder_state, |body| body.pt(px(RESULTS_GAP)))
        } else {
            command_palette_results_container(
                results_height,
                !show_placeholder_state,
                &self.command_palette.scroll,
            )
        };

        if show_placeholder_state {
            let error = resume_view
                .then(|| self.command_palette.provider_session_error.clone())
                .flatten();
            let (icon_path, title, hint, spinning) = if show_loading_state {
                (
                    "arrow.clockwise",
                    tr!("command_palette.loading_sessions"),
                    None,
                    true,
                )
            } else if let Some(error) = error {
                (
                    "exclamationmark.triangle",
                    tr!("command_palette.could_not_load_sessions"),
                    Some(error),
                    false,
                )
            } else if self.command_palette.view == CommandPaletteView::Chats {
                (
                    "magnifyingglass",
                    tr!("command_palette.no_chats"),
                    Some(tr!("command_palette.chats_hint")),
                    false,
                )
            } else if matches!(self.command_palette.view, CommandPaletteView::Options(_)) {
                (
                    "magnifyingglass",
                    tr!("command_palette.no_options"),
                    None,
                    false,
                )
            } else if resume_view {
                (
                    "magnifyingglass",
                    tr!("command_palette.no_resume_sessions"),
                    Some(tr!("command_palette.no_resume_sessions_hint")),
                    false,
                )
            } else {
                (
                    "magnifyingglass",
                    tr!("command_palette.no_results"),
                    Some(tr!("command_palette.no_results_hint")),
                    false,
                )
            };
            results = results.child(
                div()
                    .h(px(EMPTY_RESULTS_HEIGHT))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(if spinning {
                        motion::spinner(18.0, theme.text_faint)
                    } else {
                        icon(icon_path, 18.0, theme.text_faint).into_any_element()
                    })
                    .child(
                        div()
                            .mt(px(8.0))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_secondary)
                            .child(title),
                    )
                    .when_some(hint, |empty, hint| {
                        empty.child(
                            div()
                                .w_full()
                                .px(px(10.0))
                                .text_center()
                                .mt(px(5.0))
                                .text_size(px(12.5))
                                .text_color(theme.text_tertiary)
                                .child(hint),
                        )
                    })
                    .when(show_loading_state, |empty| {
                        let provider = self.command_palette.resume_provider;
                        empty.child(
                            div()
                                .mt(px(8.0))
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(provider_mark(provider, 13.0, theme.text_secondary))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_secondary)
                                        .child(provider.display_name().to_owned()),
                                ),
                        )
                    })
                    .when(resume_view && !show_loading_state, |empty| {
                        let provider = self.command_palette.resume_provider;
                        empty.child(
                            div()
                                .relative()
                                .id("command-palette-resume-provider")
                                .mt(px(8.0))
                                .h(px(28.0))
                                .px(px(9.0))
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .cursor_default()
                                .hover(|button| button.opacity(0.88))
                                .active(|button| button.opacity(0.82))
                                .child(
                                    squircle()
                                        .rounded(px(10.0))
                                        .border(px(1.0))
                                        .border_color(theme.border)
                                        .border_inside()
                                        .absolute_expand(),
                                )
                                .child(provider_mark(provider, 13.0, theme.text_secondary))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_secondary)
                                        .child(provider.display_name().to_owned()),
                                )
                                .child(icon("chevron.down", 11.0, theme.text_secondary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_command_palette_resume_provider_view(cx);
                                    cx.stop_propagation();
                                })),
                        )
                    }),
            );
        } else if !chat_list {
            let mut previous_section = None;
            for (index, item) in items.iter().enumerate() {
                let starts_section = previous_section != Some(item.section);
                if starts_section {
                    if item.section.has_header() {
                        results =
                            results.child(SearchPalette::heading(item.section.label(), &theme));
                    }
                    previous_section = Some(item.section);
                }

                results = results.child(
                    self.render_palette_row(index, search_query, window, theme, cx)
                        .when(
                            index > 0 && starts_section && !item.section.has_header(),
                            |row| row.mt(px(RESULTS_GAP)),
                        ),
                );
            }
        }

        if let Some(worktrees) = worktrees.filter(|_| worktree_height > 0.0) {
            results = results.child(worktrees.render(results_height - fixed_height, selected, cx));
        }

        let palette = SearchPalette::new(self.command_palette.search.clone());
        let palette = match self.command_palette.view {
            CommandPaletteView::Commands => palette,
            CommandPaletteView::Rename(_) if search_query.is_empty() => palette,
            CommandPaletteView::Rename(_) => palette.trailing(self.clear_name_button(&theme, cx)),
            CommandPaletteView::Chats => palette.scope(tr!("sidebar.chats")),
            CommandPaletteView::Options(menu) => palette.scope(menu.label()),
            CommandPaletteView::Resume => palette.scope(
                tr!("command_palette.resume")
                    .trim_end_matches('…')
                    .to_owned(),
            ),
            CommandPaletteView::ResumeProviders => {
                palette.scope(tr!("command_palette.change_provider"))
            }
        };
        let card = palette
            .build_window(&theme)
            .id("command-palette-card")
            .map(|card| {
                if matches!(self.command_palette.view, CommandPaletteView::Rename(_)) {
                    card.key_context("RenamePalette")
                        .on_action(cx.listener(Self::cycle_rename_focus))
                } else {
                    Self::bind_palette_navigation(card, Self::move_command_palette_selection, cx)
                }
            })
            .on_action(cx.listener(|this, _: &OpenSubmenu, window, cx| {
                if this.command_palette.can_enter_submenu(cx) {
                    this.execute_command_palette_selection(None, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| {
                if this.command_palette.can_go_back(cx) {
                    this.dismiss_command_palette(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.execute_command_palette_selection(None, window, cx)
            }))
            .on_action(cx.listener(|this, action: &OpenRecentTask, window, cx| {
                if let Some(index) =
                    recent_task_result_index(&this.command_palette.results, action.0)
                {
                    this.execute_command_palette_selection(Some(index), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if !this.command_palette.clear_root_query(cx) {
                    this.dismiss_command_palette(window, cx);
                }
            }))
            .h(px(card_height))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(results);

        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, candidate: &str) -> Option<u32> {
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut matcher = crate::composer_complete::matcher();
        let mut buf = Vec::new();
        pattern.score(Utf32Str::new(candidate, &mut buf), &mut matcher)
    }

    #[gpui::test]
    fn direct_panels_close_and_nested_panels_restore_their_parent(cx: &mut gpui::TestAppContext) {
        let (input, _) = cx.add_window_view(TextInput::new);
        let mut palette = CommandPaletteUi::new(input);
        for entry in [PaletteEntry::Direct, PaletteEntry::Commands] {
            palette.entry = Some(entry);
            let expected = |parent| {
                if entry == PaletteEntry::Commands {
                    parent
                } else {
                    DismissTarget::Close
                }
            };
            palette.view = CommandPaletteView::Commands;
            assert_eq!(palette.dismiss_target(), DismissTarget::Close);
            for picker in [
                PalettePicker::Projects,
                PalettePicker::Models,
                PalettePicker::Branches,
            ] {
                palette.picker = Some(picker);
                assert_eq!(
                    palette.dismiss_target(),
                    expected(DismissTarget::PickerParent)
                );
            }
            palette.picker = None;
            for menu in [
                OptionMenu::Mode,
                OptionMenu::Reasoning,
                OptionMenu::Workspace,
            ] {
                palette.view = CommandPaletteView::Options(menu);
                assert_eq!(
                    palette.dismiss_target(),
                    expected(DismissTarget::CommandsFromOptions(menu))
                );
            }
            palette.view = CommandPaletteView::Chats;
            assert_eq!(
                palette.dismiss_target(),
                expected(DismissTarget::CommandsFromChats)
            );
            palette.view = CommandPaletteView::Resume;
            assert_eq!(
                palette.dismiss_target(),
                expected(DismissTarget::CommandsFromResume)
            );
            palette.view = CommandPaletteView::ResumeProviders;
            assert_eq!(palette.dismiss_target(), DismissTarget::Resume);
        }
    }

    #[gpui::test]
    fn submenu_keys_follow_the_cursor_and_leave_text_editing_intact(cx: &mut gpui::TestAppContext) {
        struct Harness(CommandPaletteUi);
        impl Harness {
            fn dismiss(&mut self) {
                match self.0.dismiss_target() {
                    DismissTarget::Close => self.0.entry = None,
                    DismissTarget::CommandsFromChats
                    | DismissTarget::CommandsFromOptions(_)
                    | DismissTarget::CommandsFromResume => {
                        self.0.view = CommandPaletteView::Commands;
                    }
                    DismissTarget::Resume => self.0.view = CommandPaletteView::Resume,
                    DismissTarget::PickerParent => self.0.picker = None,
                }
            }
        }
        impl gpui::Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .key_context("CommandPalette")
                    .on_action(cx.listener(|this, _: &OpenSubmenu, _, cx| {
                        if !this.0.can_enter_submenu(cx) {
                            cx.propagate();
                            return;
                        }
                        this.0.view = match this.0.results[this.0.selected].action {
                            PaletteAction::Chats => CommandPaletteView::Chats,
                            PaletteAction::Resume => CommandPaletteView::Resume,
                            PaletteAction::ChooseResumeProvider => {
                                CommandPaletteView::ResumeProviders
                            }
                            PaletteAction::Options(menu) => CommandPaletteView::Options(menu),
                            _ => panic!("a leaf command must not open a submenu"),
                        };
                    }))
                    .on_action(cx.listener(|this, _: &Back, _, cx| {
                        if this.0.can_go_back(cx) {
                            this.dismiss();
                        }
                    }))
                    .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
                        if !this.0.clear_root_query(cx) {
                            this.dismiss();
                        }
                    }))
                    .child(self.0.search.clone())
            }
        }
        cx.update(crate::ui::text_field::init_keys);
        cx.update(init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextInput::new(window, cx));
            let mut palette = CommandPaletteUi::new(input);
            palette.entry = Some(PaletteEntry::Commands);
            palette.results.push(CommandPaletteItem::command(
                PaletteSection::Commands,
                "Resume".into(),
                "arrow.clockwise",
                None,
                PaletteAction::Resume,
                "",
                0,
            ));
            Harness(palette)
        });
        let input = view.read_with(cx, |view, _| view.0.search.clone());
        cx.update(|window, cx| window.focus(&input.read(cx).focus(), cx));
        cx.simulate_keystrokes("left backspace right");
        assert_eq!(
            view.read_with(cx, |v, _| v.0.view),
            CommandPaletteView::Resume
        );
        view.update(cx, |view, _| {
            view.0.results[0].action = PaletteAction::ChooseResumeProvider
        });
        cx.simulate_keystrokes("right");
        assert_eq!(
            view.read_with(cx, |v, _| v.0.view),
            CommandPaletteView::ResumeProviders
        );
        view.update(cx, |view, _| {
            view.0.results[0].action = PaletteAction::SelectResumeProvider(ProviderKind::Codex)
        });
        cx.simulate_keystrokes("right left backspace");
        assert_eq!(
            view.read_with(cx, |v, _| v.0.view),
            CommandPaletteView::Commands
        );
        view.update(cx, |view, _| {
            view.0.results[0].action = PaletteAction::Chats
        });
        for key in ["escape", "backspace", "left"] {
            cx.simulate_keystrokes("right");
            assert_eq!(
                view.read_with(cx, |v, _| v.0.view),
                CommandPaletteView::Chats
            );
            cx.simulate_keystrokes(key);
            assert_eq!(
                view.read_with(cx, |v, _| v.0.view),
                CommandPaletteView::Commands
            );
        }
        for menu in [
            OptionMenu::Reasoning,
            OptionMenu::Mode,
            OptionMenu::Workspace,
        ] {
            view.update(cx, |view, _| {
                view.0.results[0].action = PaletteAction::Options(menu)
            });
            input.update(cx, |input, cx| input.set_content("ab", cx));
            cx.simulate_keystrokes("left right backspace");
            input.read_with(cx, |input, _| assert_eq!(input.content(), "a"));
            assert_eq!(
                view.read_with(cx, |v, _| v.0.view),
                CommandPaletteView::Commands
            );
            cx.simulate_keystrokes("right");
            assert_eq!(
                view.read_with(cx, |v, _| v.0.view),
                CommandPaletteView::Options(menu)
            );
            cx.simulate_keystrokes("backspace left");
            assert_eq!(
                view.read_with(cx, |v, _| v.0.view),
                CommandPaletteView::Commands
            );
        }

        assert!(view.read_with(cx, |v, _| v.0.is_open()));
        input.update(cx, |input, cx| input.set_content("mode", cx));
        cx.simulate_keystrokes("escape");
        input.read_with(cx, |input, _| assert!(input.content().is_empty()));
        assert!(view.read_with(cx, |v, _| v.0.is_open()));
        cx.simulate_keystrokes("right");
        input.update(cx, |input, cx| input.set_content("filter", cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(
            view.read_with(cx, |v, _| v.0.view),
            CommandPaletteView::Commands
        );
        assert!(view.read_with(cx, |v, _| v.0.is_open()));

        for key in ["escape", "backspace"] {
            view.update(cx, |view, _| {
                view.0.entry = Some(PaletteEntry::Direct);
                view.0.view = CommandPaletteView::Options(OptionMenu::Mode);
            });
            input.update(cx, |input, cx| input.set_content("ab", cx));
            cx.simulate_keystrokes("backspace");
            input.read_with(cx, |input, _| assert_eq!(input.content(), "a"));
            assert!(view.read_with(cx, |v, _| v.0.is_open()));
            if key == "backspace" {
                cx.simulate_keystrokes("backspace");
                assert!(view.read_with(cx, |v, _| v.0.is_open()));
            }
            cx.simulate_keystrokes(key);
            assert!(!view.read_with(cx, |v, _| v.0.is_open()));
        }
    }

    #[test]
    fn fuzzy_search_matches_command_words_and_initials() {
        assert!(score("open proj", "Open project folder repository").is_some());
        assert!(score("cmptr use", "Computer Use settings accessibility").is_some());
        assert!(score("totally absent", "Open project folder repository").is_none());
    }

    #[test]
    fn copy_identifier_commands_use_the_selected_tasks_live_ids() {
        let mut session = AgentSession::new(Uuid::nil(), ProviderKind::Codex);
        session.id = Uuid::parse_str("ed28ee51-43cf-4a83-a52f-04c509ca2c09").unwrap();

        assert_eq!(
            PaletteIdentifier::TaskId.value(Some(&session)).as_deref(),
            Some("ed28ee51-43cf-4a83-a52f-04c509ca2c09")
        );
        assert_eq!(
            PaletteIdentifier::AgentCliThreadId.value(Some(&session)),
            None
        );

        session.provider_cursor = Some(ProviderResumeCursor::Codex {
            thread_id: "019cfd7a-6942-78b1-9d47-30576c562321".into(),
        });
        assert_eq!(
            PaletteIdentifier::AgentCliThreadId
                .value(Some(&session))
                .as_deref(),
            Some("019cfd7a-6942-78b1-9d47-30576c562321")
        );
    }

    #[test]
    fn provider_session_identity_uses_provider_and_native_id() {
        let listed = ProviderResumeCursor::Claude {
            session_id: "11111111-1111-4111-8111-111111111111".into(),
            resume_at: None,
        };
        let imported = ProviderResumeCursor::Claude {
            session_id: "11111111-1111-4111-8111-111111111111".into(),
            resume_at: Some("native-message".into()),
        };
        let other = ProviderResumeCursor::Codex {
            thread_id: "11111111-1111-4111-8111-111111111111".into(),
        };

        assert!(same_provider_session(&listed, &imported));
        assert!(!same_provider_session(&listed, &other));
    }

    #[test]
    fn scroll_indexes_include_section_headers() {
        let sections = [
            PaletteSection::Sessions,
            PaletteSection::Providers,
            PaletteSection::ServiceTier,
            PaletteSection::ServiceTier,
            PaletteSection::Commands,
            PaletteSection::Settings,
        ];
        let scroll_index = |selected: usize| {
            let mut headers = 0;
            let mut previous = None;
            for section in sections.iter().take(selected + 1) {
                if previous != Some(*section) {
                    if section.has_header() {
                        headers += 1;
                    }
                    previous = Some(*section);
                }
            }
            selected + headers
        };
        assert_eq!(scroll_index(0), 1);
        assert_eq!(scroll_index(1), 2);
        assert_eq!(scroll_index(2), 4);
        assert_eq!(scroll_index(3), 5);
        assert_eq!(scroll_index(4), 6);
        assert_eq!(scroll_index(5), 8);
    }

    #[test]
    fn arrows_wrap_while_page_and_boundary_keys_clamp() {
        assert_eq!(next_selection_index(0, 5, -1), Some(4));
        assert_eq!(next_selection_index(4, 5, 1), Some(0));
        assert_eq!(next_selection_index(3, 5, PAGE_STEP), Some(4));
        assert_eq!(next_selection_index(1, 5, -PAGE_STEP), Some(0));
        assert_eq!(next_selection_index(2, 5, isize::MIN), Some(0));
        assert_eq!(next_selection_index(2, 5, isize::MAX), Some(4));
        assert_eq!(next_selection_index(0, 0, 1), None);
    }

    #[test]
    fn numeric_shortcuts_address_only_recent_chat_rows() {
        let results = [
            PaletteSection::Chats,
            PaletteSection::Chats,
            PaletteSection::Commands,
            PaletteSection::Chats,
        ]
        .into_iter()
        .enumerate()
        .map(|(order, section)| {
            CommandPaletteItem::command(
                section,
                String::new(),
                "magnifyingglass",
                (order < 2).then_some("⌘1"),
                PaletteAction::NewTask,
                "",
                order,
            )
        })
        .collect::<Vec<_>>();

        assert_eq!(recent_task_result_index(&results, 0), Some(0));
        assert_eq!(recent_task_result_index(&results, 1), Some(1));
        assert_eq!(recent_task_result_index(&results, 2), None);
        assert_eq!(recent_task_result_index(&results[2..], 0), None);
    }

    #[test]
    fn no_results_appears_only_after_background_search_settles() {
        assert!(!should_show_command_palette_empty_state(0, true));
        assert!(should_show_command_palette_empty_state(0, false));
        assert!(!should_show_command_palette_empty_state(1, false));
        assert!(should_keep_previous_command_palette_results(0, true, 1));
        assert!(!should_keep_previous_command_palette_results(0, false, 1));
        assert!(!should_keep_previous_command_palette_results(1, true, 1));
    }

    #[test]
    fn result_height_hugs_rows_and_section_headers() {
        let item = |section, order| {
            CommandPaletteItem::command(
                section,
                format!("Item {order}"),
                "magnifyingglass",
                None,
                PaletteAction::NewTask,
                "",
                order,
            )
        };
        let items = vec![
            item(PaletteSection::Commands, 0),
            item(PaletteSection::Commands, 1),
            item(PaletteSection::Settings, 2),
        ];
        assert_eq!(
            command_palette_results_height(&items, false, MAX_CARD_HEIGHT),
            RESULTS_GAP + SECTION_HEADER_HEIGHT + RESULT_ROW_HEIGHT * 3.0
        );
        assert_eq!(
            command_palette_results_height(&[], true, MAX_CARD_HEIGHT),
            EMPTY_RESULTS_HEIGHT
        );
        let commands = vec![item(PaletteSection::Commands, 0); 30];
        assert_eq!(
            command_palette_results_height(&commands, false, MAX_CARD_HEIGHT - CARD_INSETS),
            MAX_CARD_HEIGHT - CARD_INSETS,
        );
        for section in [PaletteSection::Providers, PaletteSection::Chats] {
            let rows = [item(section, 0), item(section, 1)];
            assert_eq!(
                command_palette_results_height(&rows, false, MAX_CARD_HEIGHT),
                RESULTS_GAP + RESULT_ROW_HEIGHT * 2.0
            );
        }
    }

    #[gpui::test]
    fn inline_model_search_keeps_the_palette_origin_and_returns_after_editing(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Harness {
            commands: Entity<TextInput>,
            models: Entity<TextInput>,
            nested: bool,
        }

        impl gpui::Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::current(cx);
                let layer = command_palette_layer(60.0);
                let layer = if self.nested {
                    layer.child(
                        crate::ui::menu::child_menu_surface(
                            self.models.clone(),
                            cx.listener(|this, _, _, cx| {
                                this.nested = false;
                                cx.notify();
                            }),
                        )
                        .w_full()
                        .max_w(px(SearchPalette::WIDTH))
                        .child(
                            SearchPalette::new(self.models.clone())
                                .scope("Choose model")
                                .build_window(&theme)
                                .child(div().h(px(120.0))),
                        ),
                    )
                } else {
                    layer.child(
                        SearchPalette::new(self.commands.clone())
                            .build_window(&theme)
                            .child(div().h(px(260.0))),
                    )
                };
                div()
                    .size_full()
                    .child(gpui::deferred(layer).with_priority(3))
            }
        }

        cx.update(crate::ui::text_field::init_keys);
        cx.update(crate::ui::menu::init);
        let (view, cx) = cx.add_window_view(|window, cx| Harness {
            commands: cx.new(|cx| TextInput::new(window, cx)),
            models: cx.new(|cx| TextInput::new(window, cx)),
            nested: false,
        });
        let (commands, models) =
            view.read_with(cx, |view, _| (view.commands.clone(), view.models.clone()));
        commands.update(cx, |input, cx| input.set_content("model", cx));
        let root = cx.debug_bounds("search-palette-background").unwrap();
        let focus = models.read_with(cx, |input, _| input.focus());
        for key in ["left", "backspace"] {
            view.update(cx, |view, cx| {
                view.nested = true;
                cx.notify();
            });
            let child = cx.debug_bounds("search-palette-background").unwrap();
            assert_eq!(child.origin, root.origin);
            assert_eq!(child.size.width, root.size.width);
            assert!(child.size.height < root.size.height);
            cx.update(|window, cx| window.focus(&focus, cx));
            models.update(cx, |input, cx| input.set_content("ab", cx));
            cx.simulate_keystrokes("left backspace");
            models.read_with(cx, |input, _| assert_eq!(input.content(), "b"));
            cx.simulate_keystrokes("right backspace");
            assert!(view.read_with(cx, |view, _| view.nested));
            cx.simulate_keystrokes(key);
            assert!(!view.read_with(cx, |view, _| view.nested));
            commands.read_with(cx, |input, _| assert_eq!(input.content(), "model"));
        }
    }

    #[gpui::test]
    fn palette_scroll_reaches_the_card_edge_and_leaves_padding_after_the_last_row(
        cx: &mut gpui::TestAppContext,
    ) {
        struct ResultsHarness {
            input: Entity<TextInput>,
            selected: usize,
            scroll: ScrollHandle,
            section: PaletteSection,
        }

        impl gpui::Render for ResultsHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                crate::ui::squircle::test_support::clear(window, cx);
                let theme = Theme::current(cx);
                let viewport_height = RESULT_ROW_HEIGHT * 3.0;
                let mut palette = SearchPalette::new(self.input.clone());
                if self.section == PaletteSection::Providers {
                    palette = palette.scope("Change provider");
                }
                let card =
                    palette
                        .build(&theme)
                        .key_context("CommandPalette")
                        .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                            this.selected = this.selected.saturating_sub(1);
                            reveal_command_palette_item(&this.scroll, this.selected);
                            cx.notify();
                        }))
                        .h(px(CARD_INSETS + viewport_height))
                        .child(
                            command_palette_results_container(viewport_height, true, &self.scroll)
                                .children((0usize..12).map(|index| {
                                    SearchPalette::row(
                                        ("result", index),
                                        "Result",
                                        index == self.selected,
                                        &theme,
                                    )
                                    .map(SearchPalette::clip_row)
                                    .on_highlight(cx.listener(move |this, _, _, cx| {
                                        this.selected = index;
                                        cx.notify();
                                    }))
                                })),
                        );
                let scroll = scroll::PaletteScroll::Results(self.scroll.clone());
                div()
                    .relative()
                    .w(px(SearchPalette::WIDTH))
                    .child(card)
                    .child(SearchPalette::scroll_divider(
                        theme.border_strong,
                        move || scroll.scrolled(),
                    ))
            }
        }

        let viewport_height = RESULT_ROW_HEIGHT * 3.0;
        cx.update(crate::ui::text_field::init_keys);
        cx.update(init);
        let card_height = CARD_INSETS + viewport_height;
        let item_count = 12;
        for section in [PaletteSection::Commands, PaletteSection::Providers] {
            let scroll = ScrollHandle::new();
            let (view, cx) = cx.add_window_view(|window, cx| ResultsHarness {
                input: cx.new(|cx| TextInput::new(window, cx)),
                scroll: scroll.clone(),
                selected: 0,
                section,
            });
            let focus = view.read_with(cx, |view, cx| view.input.read(cx).focus());
            cx.update(|window, cx| window.focus(&focus, cx));
            let divider_visible = |window: &mut Window, cx: &mut App| {
                let scale = window.scale_factor();
                window.painted_quads().iter().any(|quad| {
                    quad.bounds.top().0 == scroll.bounds().top().as_f32() * scale
                        && quad.bounds.size.height.0 == 1.0
                        && quad.bounds.size.width.0 == SearchPalette::WIDTH * scale
                        && quad.background.as_solid() == Some(Theme::current(cx).border_strong)
                })
            };
            assert!(!cx.update(divider_visible));
            for selected in [5, item_count - 1] {
                cx.update(|_, cx| {
                    reveal_command_palette_item(&scroll, selected);
                    view.update(cx, |_, cx| cx.notify());
                });
                let item = scroll.bounds_for_item(selected).unwrap();
                assert_eq!(
                    scroll.bounds().bottom() - (item.bottom() + scroll.offset().y),
                    px(SearchPalette::INSET),
                );
            }
            assert!(cx.update(divider_visible));
            let first = scroll.bounds_for_item(0).unwrap();
            let last = scroll.bounds_for_item(item_count - 1).unwrap();
            let visible_bottom = last.bottom() + scroll.offset().y;
            assert_eq!(first.top() - scroll.bounds().top(), px(RESULTS_GAP));
            assert_eq!(scroll.bounds().bottom(), px(card_height));
            assert_eq!(px(card_height) - visible_bottom, px(SearchPalette::INSET));
            assert_eq!(
                cx.debug_bounds("search-palette-background").unwrap().size,
                gpui::size(px(SearchPalette::WIDTH), px(card_height)),
                "the squircle must cover the panel's bottom gutter",
            );
            cx.update(|_, cx| {
                scroll.set_offset(gpui::Point::default());
                view.update(cx, |_, cx| cx.notify());
            });
            assert!(!cx.update(divider_visible));
            // Scrolling puts the fourth row under a pointer resting on the third.
            let pointer = gpui::point(px(60.0), scroll.bounds().bottom() - px(12.0));
            cx.simulate_mouse_move(pointer, None, gpui::Modifiers::none());
            assert_eq!(view.read_with(cx, |view, _| view.selected), 2);
            cx.simulate_event(gpui::ScrollEvent {
                position: pointer,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-17.0))),
                ..Default::default()
            });
            assert_eq!(scroll.offset().y, px(-17.0));
            assert!(cx.update(divider_visible));
            assert_eq!(view.read_with(cx, |view, _| view.selected), 2);
            cx.update(|window, cx| {
                let color = Theme::current(cx).menu_selection.background;
                let surfaces = crate::ui::squircle::test_support::painted_surfaces(window, cx);
                let mut highlights = surfaces
                    .iter()
                    .filter(|quad| quad.background.as_solid() == Some(color));
                let selected = scroll.bounds_for_item(2).unwrap().top() + scroll.offset().y;
                assert_eq!(
                    highlights.next().unwrap().bounds.top().0,
                    selected.as_f32() * window.scale_factor()
                );
                assert!(
                    highlights.next().is_none(),
                    "scroll must not paint a second highlight"
                );
            });
            // A small move inside the same hitbox must immediately resume selection.
            cx.simulate_mouse_move(
                gpui::point(pointer.x + px(1.0), pointer.y),
                None,
                gpui::Modifiers::none(),
            );
            assert_eq!(view.read_with(cx, |view, _| view.selected), 3);
            cx.executor().advance_clock(Duration::from_millis(250));
            assert_eq!(scroll.offset().y, px(-17.0));
            cx.update(|window, cx| {
                let surfaces = crate::ui::squircle::test_support::painted_surfaces(window, cx);
                let scale = window.scale_factor();
                let field_width = (SearchPalette::WIDTH - 2.0 * SearchPalette::INSET) * scale;
                let field = surfaces
                    .iter()
                    .find(|quad| {
                        quad.bounds.size.width.0 == field_width
                            && quad.background.as_solid() == Some(Theme::current(cx).fill_strong)
                    })
                    .expect("the search field must have a background");
                let top_gap = field.bounds.top().0 / scale - 1.0; // Inside the card border.
                let bottom_gap = scroll.bounds().top().as_f32() - field.bounds.bottom().0 / scale;
                assert_eq!((top_gap, bottom_gap), (4.0, 4.0));
                let highlight = surfaces
                    .iter()
                    .find(|quad| {
                        quad.background.as_solid()
                            == Some(Theme::current(cx).menu_selection.background)
                    })
                    .expect("the hovered row must have a highlight");
                let clip = highlight.content_mask.bounds.bottom().0;
                assert!(highlight.bounds.bottom().0 > clip);
                assert_eq!(clip, card_height * window.scale_factor());
            });
            cx.simulate_keystrokes("up");
            assert_eq!(view.read_with(cx, |view, _| view.selected), 2);
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(pointer.x + px(1.0), pointer.y),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-10_000.0))),
                ..Default::default()
            });
            assert_eq!(scroll.offset().y, -scroll.max_offset().y);
            assert_eq!(view.read_with(cx, |view, _| view.selected), 2);
            assert_eq!(
                scroll.bounds().bottom() - (last.bottom() + scroll.offset().y),
                px(SearchPalette::INSET),
            );
            cx.simulate_keystrokes("up");
            assert!(cx.update(divider_visible));
            let second = scroll.bounds_for_item(1).unwrap();
            assert_eq!(
                second.top() + scroll.offset().y - scroll.bounds().top(),
                px(RESULTS_GAP)
            );
        }
    }

    #[test]
    fn render_reads_only_the_cached_result_snapshot() {
        let source = include_str!("./command_palette.rs");
        let start = source
            .find("\n    pub(super) fn render_command_palette(")
            .expect("render function must exist");
        let end = source[start..]
            // Match from the final newline only so this accepts both LF and
            // CRLF checkouts.
            .find("\n#[cfg(test)]")
            .map(|offset| start + offset)
            .expect("test module marker must exist");
        let render = &source[start..end];
        for forbidden in [
            "refresh_command_palette_results(",
            "command_palette_task_candidates(",
            "session_message_search(",
            "background_executor(",
            "std::fs",
            "Command::new",
            "read_dir",
        ] {
            assert!(
                !render.contains(forbidden),
                "palette render must not call `{forbidden}`"
            );
        }
    }
}
