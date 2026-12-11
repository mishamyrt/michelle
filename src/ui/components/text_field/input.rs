use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use crate::syntax::{self, Lang, TokenClass};
use crate::theme::SelectionColors;
use crate::ui::menu::{ContextMenuHandle, MenuItem, context_menu};
use crate::ui::{
    Theme,
    scrollbar::{self, ScrollbarState},
    syntax::SyntaxColors,
};
use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollHandle, SharedString, Subscription, TextLayout, UTF16Selection, Window,
    point, prelude::*, px,
};
use gpui::{
    CursorStyle, DispatchPhase, Element, ElementId, ElementInputHandler, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, PaintQuad, StyledText, TextRun, UnderlineStyle, div,
    fill, size,
};
use unicode_segmentation::UnicodeSegmentation;

mod blink;
mod history;
mod ime;
mod keys;
mod navigation;
#[cfg(test)]
mod tests;

use blink::BlinkCursor;
use history::EditHistory;
use keys::*;
pub use keys::{Copy, Cut, Paste, Redo, SelectAll, SubmitSteer, Undo, init_keys};

#[derive(Clone)]
pub enum InputEvent {
    /// Enter — or, in a one-line field, the primary-modifier chord too. The
    /// content is delivered as-is and survives the submission; an owner that
    /// consumes what it submits (the composer) trims and clears itself.
    Submit(String),
    /// The field took focus. A file editor uses this to re-read its file, so
    /// clicking back into it picks up changes made on disk meanwhile.
    Focus,
    /// The text content actually changed. Parents that derive UI from the
    /// content — filter lists, draft state, dirty markers — react to this,
    /// never to raw notifies: the field also notifies for caret blinks and
    /// selection changes, and re-rendering an owner twice a second for a
    /// blinking caret is exactly the per-frame waste the field exists to
    /// contain.
    Edited,
    /// Backspace with nothing left to delete. Owners with something staged
    /// behind the field — the composer's attachments — listen for this;
    /// everyone else ignores it.
    BackspaceOnEmpty,
}

/// Clipboard payloads emitted instead of a text splice: images/files from
/// [`TextInput::media_paste`] and large text from an opted-in composer.
/// The composer persists them and presents them as attachment chips.
#[derive(Clone)]
pub struct MediaPaste(pub Vec<ClipboardEntry>);

/// Respect the representation priority chosen by the source application.
/// Finder puts paths first (and a text fallback second), while screenshots put
/// an image first. Text-first clipboard content remains ordinary text paste.
fn media_paste_entries(clipboard: &ClipboardItem) -> Option<Vec<ClipboardEntry>> {
    if !matches!(
        clipboard.entries().first(),
        Some(ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_))
    ) {
        return None;
    }
    let entries = clipboard
        .entries()
        .iter()
        .filter(|entry| {
            matches!(
                entry,
                ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_)
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    (!entries.is_empty()).then_some(entries)
}

/// The web's input/textarea split, because it is the load-bearing one: a
/// single-line field never wraps — overlong text slides horizontally under a
/// clipped viewport, pasted breaks collapse to spaces, and Enter always
/// submits, keeping the content the way a find bar keeps its query — while a
/// multi-line field wraps, keeps pasted breaks, and gives vertical arrows to
/// the caret. Everything else a specialised field wants layers on through
/// explicit options ([`multi_line`](TextInput::multi_line),
/// [`submit_on_enter`](TextInput::submit_on_enter),
/// [`auto_height`](TextInput::auto_height),
/// [`media_paste`](TextInput::media_paste)) or a wrapper component.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FieldMode {
    #[default]
    SingleLine,
    MultiLine,
}

/// Normalise clipboard text for the field it lands in: a single-line field
/// collapses breaks to spaces, a multi-line field keeps them, with CRLF and
/// lone CR folded to the `\n` the layout shapes its lines on.
fn pasted_text_for_mode(mode: FieldMode, text: &str) -> String {
    match mode {
        FieldMode::SingleLine => text.replace(['\n', '\r'], " "),
        FieldMode::MultiLine => text.replace("\r\n", "\n").replace('\r', "\n"),
    }
}

/// Tallest an [`auto_height`](TextInput::auto_height) field grows before
/// its text scrolls under an overlay scrollbar instead of growing the card.
const AUTO_HEIGHT_MAX: Pixels = px(300.);

/// The shared text engine under every box that takes typing — search inputs,
/// the address bar, file editors, and the composer wrapper: native macOS
/// editing and IME composition, grouped undo history, mouse selection, and
/// paint-only syntax colouring, specialised through config rather than forks.
pub struct TextInput {
    focus_handle: FocusHandle,
    mode: FieldMode,
    read_only: bool,
    /// Enter submits this multi-line field instead of inserting a newline;
    /// Shift+Enter still breaks the line. (One-line fields always submit.)
    submit_on_enter: bool,
    /// The field grows with its content up to [`AUTO_HEIGHT_MAX`] before
    /// scrolling. Text metrics come from the embedding view.
    auto_height: bool,
    /// Image and file pastes surface as [`MediaPaste`] instead of being
    /// swallowed by the text path.
    accepts_media_paste: bool,
    attachment_paste_min_chars: Option<usize>,
    /// Escape clears the field when it has content; an empty field lets the
    /// keystroke fall through to the surface's own escape.
    clear_on_escape: bool,
    /// The focusing click selects the whole content on release, the way a
    /// browser address bar arms its URL for retyping.
    select_all_on_focus_click: bool,
    /// A plain click landed while the field was unfocused; unless it grows
    /// into a drag-selection first, the release selects everything.
    focus_click_select_all: bool,
    /// Language for paint-only syntax colouring, in code mode.
    language: Option<Lang>,
    /// Cached token spans over `content`, as absolute byte ranges. Recomputed
    /// only when the content changes, so painting a large file is free.
    highlight: Vec<(Range<usize>, TokenClass)>,
    /// Find-in-file match ranges painted as washes under the text, sorted and
    /// non-overlapping. Owned by the find bar, which recomputes them whenever
    /// the content or the query changes; the field only paints them.
    search_matches: Vec<Range<usize>>,
    /// Index into `search_matches` of the match navigation is on, painted
    /// stronger than its siblings.
    active_search_match: Option<usize>,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// How far a single-line field's text is slid left of its
    /// clipped viewport, in pixels. Reconciled every prepaint to keep the
    /// caret in view; pinned to zero while the field is unfocused so the
    /// address bar's page echo shows the start of the URL.
    scroll_offset: Pixels,
    /// Vertical scroll state for an auto-height field, whose height is
    /// capped at [`AUTO_HEIGHT_MAX`].
    scroll_handle: ScrollHandle,
    scrollbar_state: Rc<ScrollbarState>,
    /// Horizontal inset an auto-height embedder moves inside the field, so
    /// the scroll viewport — and the overlay scrollbar pinned to its edge —
    /// runs to the card's edge while the text keeps the inset.
    padding_x: Pixels,
    /// The `(caret, content length, wrap width, line height)` last followed.
    /// Prepaint scrolls the caret back into view only when this
    /// changes, so a manual wheel scroll away from the caret holds until the
    /// caret itself next moves.
    caret_reconciled: Option<(usize, usize, Pixels, Pixels)>,
    last_layout: Option<TextLayout>,
    /// Horizontal goal and soft-wrap affinity for consecutive Up/Down
    /// presses. A byte offset at a wrap boundary can mean either the end of
    /// one visual row or the start of the next, so the offset alone is not
    /// enough to reproduce native textarea movement or paint its caret.
    vertical_navigation: Option<VerticalNavigation>,
    is_selecting: bool,
    selected_word_range: Option<Range<usize>>,
    history: EditHistory,
    external_context_menu_focus_holds: usize,
    context_menu: ContextMenuHandle,
    blink_cursor: Entity<BlinkCursor>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy)]
struct VerticalNavigation {
    /// Desired horizontal position within a visual row. This survives a
    /// shorter intermediate row so moving again can return to the old column.
    goal_x: Pixels,
    /// The visual row carrying the caret, including soft-wrapped rows.
    visual_row: usize,
    /// Actual caret x within `visual_row`, which can be less than `goal_x`
    /// when that row is shorter.
    cursor_x: Pixels,
    cursor_offset: usize,
    layout_width: Pixels,
}

impl TextInput {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let blink_cursor = cx.new(|_| BlinkCursor::new());
        let _subscriptions = vec![
            cx.observe(&blink_cursor, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |input, window, cx| {
                if window.is_window_active()
                    && (input.focus_handle.is_focused(window)
                        || input.context_menu_preserves_visual_focus())
                {
                    input.blink_cursor.update(cx, |cursor, cx| cursor.start(cx));
                } else if !window.is_window_active() {
                    input.blink_cursor.update(cx, |cursor, cx| cursor.stop(cx));
                }
            }),
            cx.on_focus(&focus_handle, window, Self::on_focus),
            cx.on_blur(&focus_handle, window, Self::on_blur),
        ];
        Self {
            focus_handle,
            mode: FieldMode::SingleLine,
            read_only: false,
            submit_on_enter: false,
            auto_height: false,
            accepts_media_paste: false,
            attachment_paste_min_chars: None,
            clear_on_escape: false,
            select_all_on_focus_click: false,
            focus_click_select_all: false,
            language: None,
            highlight: Vec::new(),
            search_matches: Vec::new(),
            active_search_match: None,
            content: "".into(),
            placeholder: "".into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            scroll_offset: px(0.),
            scroll_handle: ScrollHandle::new(),
            scrollbar_state: ScrollbarState::new(),
            padding_x: px(0.),
            caret_reconciled: None,
            last_layout: None,
            vertical_navigation: None,
            is_selecting: false,
            selected_word_range: None,
            history: EditHistory::default(),
            external_context_menu_focus_holds: 0,
            context_menu: {
                // The menu takes real focus while open, so the composer holds
                // its caret visible for the duration — otherwise right-clicking
                // the input looks like it defocused.
                let composer = cx.entity().downgrade();
                ContextMenuHandle::new(cx).on_toggle(move |open, window, cx| {
                    let _ = composer.update(cx, |composer: &mut Self, cx| {
                        if open {
                            composer.preserve_visual_focus_for_context_menu(window, cx);
                        } else {
                            composer.release_visual_focus_for_context_menu(window, cx);
                        }
                    });
                })
            },
            blink_cursor,
            _subscriptions,
        }
    }

    pub(crate) fn tab_stop(mut self) -> Self {
        self.focus_handle = self.focus_handle.tab_index(0).tab_stop(true);
        self
    }

    pub fn focus(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn is_visually_focused(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window) || self.context_menu_preserves_visual_focus()
    }

    pub fn preserve_visual_focus_for_context_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_visually_focused(window) {
            return false;
        }
        self.external_context_menu_focus_holds += 1;
        cx.notify();
        true
    }

    pub fn release_visual_focus_for_context_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.external_context_menu_focus_holds =
            self.external_context_menu_focus_holds.saturating_sub(1);
        if !self.is_visually_focused(window) {
            self.blink_cursor.update(cx, |cursor, cx| cursor.stop(cx));
        }
        cx.notify();
    }

    fn context_menu_preserves_visual_focus(&self) -> bool {
        self.external_context_menu_focus_holds > 0
    }

    /// Placeholder shown while the field is empty.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Replace the placeholder after construction. Picker fields use this to
    /// name the workspace they are searching without recreating the focused
    /// input entity whenever the selected project changes.
    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    /// Let the text wrap onto multiple lines: Enter inserts a newline unless
    /// [`submit_on_enter`](Self::submit_on_enter) rebinds it, and pasted
    /// breaks survive. The field inherits the caller's text metrics, so a
    /// gutter beside an editor can rely on the same line height.
    pub fn multi_line(mut self) -> Self {
        self.mode = FieldMode::MultiLine;
        self
    }

    /// Paint-only syntax colouring for `language`, when recognised.
    pub fn syntax(mut self, language: Option<&str>) -> Self {
        self.language = language.and_then(syntax::lang_for_tag);
        self
    }

    /// Make Enter submit this multi-line field instead of inserting a
    /// newline; Shift+Enter still breaks the line.
    pub fn submit_on_enter(mut self) -> Self {
        self.submit_on_enter = true;
        self
    }

    /// Grow using the caller's text metrics up to [`AUTO_HEIGHT_MAX`], then
    /// scroll under an overlay scrollbar that follows the caret.
    pub fn auto_height(mut self) -> Self {
        self.auto_height = true;
        self
    }

    /// Surface image and file pastes as a [`MediaPaste`] event instead of
    /// swallowing them; text-first clipboards still paste as text.
    pub fn media_paste(mut self) -> Self {
        self.accepts_media_paste = true;
        self
    }

    /// Route clipboard text at or above the given character count through `MediaPaste`.
    pub(crate) fn attach_text_pastes_at(&mut self, min_chars: usize) {
        self.attachment_paste_min_chars = Some(min_chars);
    }

    /// Make Escape clear the field first, the filter-field convention: only
    /// a second press on the emptied field reaches the surface's own escape
    /// (dismissing the popover or palette around it).
    pub fn clear_on_escape(mut self) -> Self {
        self.clear_on_escape = true;
        self
    }

    /// Horizontal inset kept inside the field's scroll viewport rather than
    /// on the embedding card, so the overlay scrollbar sits at the card's
    /// edge instead of floating next to the text.
    pub fn set_padding_x(&mut self, padding: Pixels) {
        self.padding_x = padding;
    }

    /// Make the focusing click select the whole content on release, the way a
    /// browser address bar arms its URL for retyping. A drag from unfocused
    /// still selects the dragged range, and the next click places the caret.
    pub fn select_all_on_focus_click(mut self) -> Self {
        self.select_all_on_focus_click = true;
        self
    }

    /// Reject edits while still allowing selection and copy.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Flip read-only after construction. A file editor starts locked because
    /// its contents are still being read off the UI thread, and unlocks once
    /// the read lands and says the file is writable.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Re-tokenize after a content change. Cheap for a composer (no language),
    /// one linear pass for a code editor.
    fn refresh_highlight(&mut self) {
        let Some(language) = self.language else {
            return;
        };
        self.highlight.clear();
        let mut line_start = 0;
        for (line, tokens) in self
            .content
            .split('\n')
            .zip(syntax::tokenize(language, &self.content))
        {
            self.highlight.extend(tokens.into_iter().map(|token| {
                (
                    line_start + token.range.start..line_start + token.range.end,
                    token.class,
                )
            }));
            line_start += line.len() + 1;
        }
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    /// The caret's byte offset into `content`.
    pub fn cursor(&self) -> usize {
        self.cursor_offset()
    }

    /// Splice `text` over `range` and put the caret after it. This is the
    /// autocompletion insert: unlike [`EntityInputHandler::replace_text_in_range`]
    /// it takes byte offsets and no window, so an action handler can call it.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let range = range.start.min(self.content.len())..range.end.min(self.content.len());
        if !self.content.is_char_boundary(range.start)
            || !self.content.is_char_boundary(range.end)
            || range.start > range.end
        {
            return;
        }
        // A discrete undo step: picking a completion or replacing a match
        // must not coalesce with the typing around it.
        self.history.seal();
        self.record_edit_history(&range, text, false);
        self.content =
            (self.content[..range.start].to_owned() + text + &self.content[range.end..]).into();
        let offset = range.start + text.len();
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.marked_range = None;
        self.vertical_navigation = None;
        self.history.seal();
        self.refresh_highlight();
        self.pause_blink_cursor(cx);
        cx.emit(InputEvent::Edited);
        cx.notify();
    }

    /// Replace the painted find-match washes. Ranges must be sorted and
    /// non-overlapping; `active` indexes into `matches`. Purely visual — the
    /// content is untouched, so no [`InputEvent::Edited`] is emitted.
    pub fn set_search_matches(
        &mut self,
        matches: Vec<Range<usize>>,
        active: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.search_matches == matches && self.active_search_match == active {
            return;
        }
        self.search_matches = matches;
        self.active_search_match = active;
        cx.notify();
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// Move the selection to `range`, as find-next does when it lands on a
    /// match. Ignored unless the range sits on character boundaries, so a
    /// selection computed against stale content cannot split a code point.
    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if range.start > range.end
            || range.end > self.content.len()
            || !self.content.is_char_boundary(range.start)
            || !self.content.is_char_boundary(range.end)
        {
            return;
        }
        self.selected_range = range;
        self.selection_reversed = false;
        self.vertical_navigation = None;
        self.pause_blink_cursor(cx);
        cx.notify();
    }

    /// Select the whole content, the way reopening a find bar re-arms its
    /// query for retyping. Unlike the `SelectAll` action this needs no window.
    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        self.vertical_navigation = None;
        self.pause_blink_cursor(cx);
        cx.notify();
    }

    /// Where `offset` sits in the window as of the last paint, with the line
    /// height, so a find bar can scroll a match into view. `None` until the
    /// field has painted once.
    pub fn position_for_offset(&self, offset: usize) -> Option<(Point<Pixels>, Pixels)> {
        let layout = self.last_layout.as_ref()?;
        let position = layout.position_for_index(offset.min(self.content.len()))?;
        Some((position, layout.line_height()))
    }

    /// Height of each logical line as laid out, so a gutter can put one number
    /// per line even when soft wrap gives a line several visual rows.
    ///
    /// Read from the previous frame's layout — a gutter is therefore one frame
    /// behind a reflow, which is invisible next to the reflow itself.
    pub fn wrapped_line_heights(&self) -> Vec<Pixels> {
        let Some(layout) = self.last_layout.as_ref() else {
            return Vec::new();
        };
        let line_height = layout.line_height();
        layout
            .line_layouts()
            .iter()
            .map(|line| line_height * (line.wrap_boundaries().len() + 1) as f32)
            .collect()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let changed = !self.content.is_empty();
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.vertical_navigation = None;
        self.highlight.clear();
        // A programmatic clear is a new baseline, not an edit to step back
        // over — a submitted prompt should not resurface via the undo shortcut.
        if changed {
            self.history = EditHistory::default();
        }
        self.pause_blink_cursor(cx);
        if changed {
            cx.emit(InputEvent::Edited);
        }
        cx.notify();
    }

    pub fn set_content(&mut self, content: impl Into<SharedString>, cx: &mut Context<Self>) {
        let content = content.into();
        let changed = self.content != content;
        self.content = content;
        let offset = self.content.len();
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.marked_range = None;
        self.vertical_navigation = None;
        // A load or reload from disk is a new baseline: undoing into text
        // from before an external change would silently revert that change.
        // An unchanged reload keeps the history alive.
        if changed {
            self.history = EditHistory::default();
        }
        self.refresh_highlight();
        self.pause_blink_cursor(cx);
        if changed {
            cx.emit(InputEvent::Edited);
        }
        cx.notify();
    }

    fn on_focus(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // Regaining focus is a gesture boundary — Zed finalizes its last
        // transaction here too — so edits from separate visits never merge
        // into one undo step.
        self.history.seal();
        self.blink_cursor.update(cx, |cursor, cx| cursor.start(cx));
        cx.emit(InputEvent::Focus);
    }

    fn on_blur(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // An armed focusing click dies with the focus it was tied to.
        self.focus_click_select_all = false;
        if self.context_menu_preserves_visual_focus() {
            cx.notify();
            return;
        }
        self.blink_cursor.update(cx, |cursor, cx| cursor.stop(cx));
    }

    fn pause_blink_cursor(&mut self, cx: &mut Context<Self>) {
        self.blink_cursor.update(cx, |cursor, cx| cursor.pause(cx));
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            // Nothing to delete; owners with something staged behind the
            // field (the composer's attachments) listen for this instead.
            cx.emit(InputEvent::BackspaceOnEmpty);
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            // Without a trustworthy layout the hard line break is the bound:
            // a stale row must never cost more than the line.
            let offset = self
                .row_edge(false)
                .map_or_else(|| self.hard_line_start(), |(offset, _)| offset);
            self.select_to(offset, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let offset = self
                .row_edge(true)
                .map_or_else(|| self.hard_line_end(), |(offset, _)| offset);
            self.select_to(self.kill_end_taking_the_break(offset), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// ctrl-u: kill to the start of the logical line, readline's
    /// `unix-line-discard`. At the line start there is nothing to take.
    fn delete_to_paragraph_start(
        &mut self,
        _: &DeleteToParagraphStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(self.hard_line_start(), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// ctrl-k: AppKit's `deleteToEndOfParagraph:`, which ignores soft wraps.
    fn delete_to_paragraph_end(
        &mut self,
        _: &DeleteToParagraphEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let offset = self.kill_end_taking_the_break(self.hard_line_end());
            self.select_to(offset, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    /// Standing on the break itself, a forward kill takes it and joins the
    /// next line up, the way readline and NSTextView do.
    fn kill_end_taking_the_break(&self, offset: usize) -> usize {
        let cursor = self.cursor_offset();
        if offset == cursor && self.content[cursor..].starts_with('\n') {
            cursor + 1
        } else {
            offset
        }
    }

    fn delete_to_previous_word(
        &mut self,
        _: &DeleteToPreviousWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(
                previous_word_boundary(&self.content, self.cursor_offset()),
                cx,
            );
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_next_word(
        &mut self,
        _: &DeleteToNextWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(next_word_boundary(&self.content, self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == FieldMode::MultiLine && !self.submit_on_enter {
            self.replace_text_in_range(None, "\n", window, cx);
            return;
        }
        // The content survives its own submission — a find bar's Enter means
        // "find next", not "send" — and goes out untrimmed because leading or
        // trailing spaces are part of what is searched for. An owner that
        // consumes what it submits (the composer wrapper) trims and clears.
        cx.emit(InputEvent::Submit(self.content.to_string()));
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == FieldMode::SingleLine {
            // Find bars and picker fields assign Shift+Enter their own meaning.
            cx.propagate();
            return;
        }
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn clear_field(&mut self, _: &Clear, _: &mut Window, cx: &mut Context<Self>) {
        if !self.clear_on_escape || self.content.is_empty() {
            cx.propagate();
            return;
        }
        self.clear(cx);
    }

    fn submit_steer(&mut self, _: &SubmitSteer, _: &mut Window, cx: &mut Context<Self>) {
        match self.mode {
            // For a one-line field the forceful chord is just Enter.
            FieldMode::SingleLine => {
                cx.emit(InputEvent::Submit(self.content.to_string()));
            }
            // Steering is prompt vocabulary. The field only propagates the
            // action; the composer wrapper claims it from an outer handler.
            FieldMode::MultiLine => cx.propagate(),
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return;
        };
        if self.accepts_media_paste
            && let Some(entries) = media_paste_entries(&clipboard)
        {
            cx.emit(MediaPaste(entries));
            return;
        }
        let Some(text) = clipboard.text() else {
            return;
        };
        if self
            .attachment_paste_min_chars
            .is_some_and(|min_chars| text.chars().take(min_chars).count() == min_chars)
        {
            cx.emit(MediaPaste(vec![ClipboardEntry::from(text)]));
            return;
        }
        let text = pasted_text_for_mode(self.mode, &text);
        // A paste is its own undo step, never part of the typing around it —
        // the native NSTextView boundary, stricter than Zed's time grouping.
        self.history.seal();
        self.replace_text_in_range(None, &text, window, cx);
        self.history.seal();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            // Nothing here to copy. The composer holds focus almost all the
            // time, so propagating lets an outer handler — the transcript's
            // text selection — answer the keystroke instead of swallowing it.
            cx.propagate();
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            // Like paste, a cut never coalesces with surrounding deletions.
            self.history.seal();
            self.replace_text_in_range(None, "", window, cx);
            self.history.seal();
        }
    }

    /// Route a splice into the history before it is applied: composition
    /// splices amend the open composition step, everything else records —
    /// and possibly coalesces — normally.
    fn record_edit_history(&mut self, range: &Range<usize>, new_text: &str, composing: bool) {
        if composing {
            self.history.record_composition(
                &self.content,
                range,
                new_text,
                self.selected_range.clone(),
                self.selection_reversed,
                Instant::now(),
            );
        } else {
            self.history.record(
                &self.content,
                range,
                new_text,
                self.selected_range.clone(),
                self.selection_reversed,
                Instant::now(),
            );
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        // While text is marked the IME owns the field; undoing under an
        // active composition would desync it.
        if self.read_only || self.marked_range.is_some() {
            return;
        }
        let Some((content, selection, selection_reversed)) = self.history.undo(&self.content)
        else {
            return;
        };
        self.apply_history_step(content, selection, selection_reversed, cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.marked_range.is_some() {
            return;
        }
        let Some((content, selection, selection_reversed)) = self.history.redo(&self.content)
        else {
            return;
        };
        self.apply_history_step(content, selection, selection_reversed, cx);
    }

    fn apply_history_step(
        &mut self,
        content: String,
        selection: Range<usize>,
        selection_reversed: bool,
        cx: &mut Context<Self>,
    ) {
        self.content = content.into();
        self.selected_range = selection;
        self.selection_reversed = selection_reversed;
        self.marked_range = None;
        self.vertical_navigation = None;
        self.refresh_highlight();
        self.pause_blink_cursor(cx);
        cx.emit(InputEvent::Edited);
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vertical_navigation = None;
        self.is_selecting = true;
        self.selected_word_range = None;
        // A plain click that is also the focusing click arms select-all for
        // its release. This handler runs before gpui's focus-on-mouse-down
        // transfer (user listeners dispatch first in the bubble phase), so
        // the pre-click focus is still observable here.
        self.focus_click_select_all = self.select_all_on_focus_click
            && event.click_count == 1
            && !event.modifiers.shift
            && !self.is_visually_focused(window);
        let offset = self.index_for_mouse_position(event.position);

        if event.click_count >= 3 {
            self.selected_range = 0..self.content.len();
            self.selection_reversed = false;
            self.selected_word_range = Some(self.selected_range.clone());
            self.pause_blink_cursor(cx);
            cx.notify();
            return;
        }

        if event.click_count == 2 {
            let range = word_range_at(&self.content, offset);
            self.selected_range = range.clone();
            self.selection_reversed = false;
            self.selected_word_range = (!range.is_empty()).then_some(range);
            self.pause_blink_cursor(cx);
            cx.notify();
            return;
        }

        if event.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn on_context_mouse_down(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = false;
        self.selected_word_range = None;
        if self.focus_click_select_all {
            self.focus_click_select_all = false;
            self.select_all_text(cx);
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
            // Growing a real drag-selection turns the focusing click into a
            // range selection; releasing must keep it.
            if !self.selected_range.is_empty() {
                self.focus_click_select_all = false;
            }
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.vertical_navigation = None;
        self.pause_blink_cursor(cx);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(layout) = self.last_layout.as_ref() else {
            return 0;
        };
        layout
            .index_for_position(position)
            .unwrap_or_else(|index| index)
            .min(self.content.len())
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.vertical_navigation = None;
        self.extend_selection_to(offset);
        self.pause_blink_cursor(cx);
        cx.notify();
    }

    /// Move the selection's live end to `offset`, keeping the soft-wrap
    /// affinity for callers that track a row themselves.
    fn extend_selection_to(&mut self, offset: usize) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        if let Some(word_range) = self.selected_word_range.as_ref() {
            self.selected_range.start = self.selected_range.start.min(word_range.start);
            self.selected_range.end = self.selected_range.end.max(word_range.end);
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for character in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += character.len_utf16();
            utf8_offset += character.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for character in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += character.len_utf8();
            utf16_offset += character.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    /// Resolves a range whose endpoints count UTF-16 units from `base`, the
    /// form macOS uses for everything relative to the marked text. The offsets
    /// have to be added in UTF-16 before the conversion; converting first and
    /// adding to `base` overshoots once anything multi-byte precedes it.
    fn range_from_relative_utf16(&self, base: usize, range: &Range<usize>) -> Range<usize> {
        let base_utf16 = self.offset_to_utf16(base);
        self.range_from_utf16(&(base_utf16 + range.start..base_utf16 + range.end))
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.content.len())
    }
}

fn previous_word_boundary(content: &str, offset: usize) -> usize {
    content[..offset]
        .split_word_bound_indices()
        .rev()
        .find(|(_, segment)| !segment.chars().all(char::is_whitespace))
        .map(|(index, _)| index)
        .unwrap_or(0)
}

fn next_word_boundary(content: &str, offset: usize) -> usize {
    content[offset..]
        .split_word_bound_indices()
        .find(|(_, segment)| !segment.chars().all(char::is_whitespace))
        .map(|(index, segment)| offset + index + segment.len())
        .unwrap_or(content.len())
}

fn word_range_at(content: &str, offset: usize) -> Range<usize> {
    content
        .split_word_bound_indices()
        .find_map(|(index, segment)| {
            let range = index..index + segment.len();
            range.contains(&offset).then_some(range)
        })
        .unwrap_or(offset..offset)
}

impl EventEmitter<InputEvent> for TextInput {}
impl EventEmitter<MediaPaste> for TextInput {}

fn cursor_should_be_visible(
    window_active: bool,
    input_focused: bool,
    context_menu_preserves_focus: bool,
    blink_visible: bool,
) -> bool {
    window_active && (context_menu_preserves_focus || (input_focused && blink_visible))
}

/// Horizontal scroll for a focused single-line field, reconciled every frame
/// against the selection the way Zed's `autoscroll_horizontally` resolves an
/// autoscroll request. `start_x`/`head_x`/`end_x` are text-relative pixel
/// positions of the selection edges (all equal for a caret), `em` is one
/// character advance of lookahead kept past the caret, and `previous` is last
/// frame's scroll, moved as little as possible:
/// - a caret, or a selection that fits, is revealed whole plus the lookahead;
/// - a partial selection too wide to fit follows its head, the way a native
///   field tracks shift+End;
/// - a whole-content selection holds still — native `selectAll` never moves
///   the view, which keeps the focus shortcut on the address bar showing the host.
fn single_line_scroll(
    previous: Pixels,
    viewport: Pixels,
    em: Pixels,
    text_width: Pixels,
    (start_x, head_x, end_x): (Pixels, Pixels, Pixels),
    whole_content_selected: bool,
) -> Pixels {
    let max_scroll = (text_width + em - viewport).max(px(0.));
    let scroll = previous.min(max_scroll).max(px(0.));
    let (target_left, target_right) = if end_x - start_x + em <= viewport {
        (start_x, end_x + em)
    } else if whole_content_selected {
        return scroll;
    } else {
        (head_x, head_x + em)
    };
    if target_left < scroll {
        target_left
    } else if target_right > scroll + viewport {
        target_right - viewport
    } else {
        scroll
    }
}

/// Vertical analogue of [`single_line_scroll`] for a composer-mode field
/// capped at [`AUTO_HEIGHT_MAX`]: scroll the viewport the minimum needed
/// to keep the caret inside it. `caret_top` is the caret's window position in
/// this frame's already-scrolled layout, and the container consumed this
/// frame's offset before prepainting children, so a correction lands on the
/// next frame — which this requests.
fn follow_caret(
    caret_top: Point<Pixels>,
    line_height: Pixels,
    scroll_handle: &ScrollHandle,
    window: &mut Window,
) {
    let viewport = scroll_handle.bounds();
    if viewport.size.height <= px(0.) {
        return;
    }
    let offset = scroll_handle.offset();
    let mut y = offset.y;
    let caret_bottom = caret_top.y + line_height;
    if caret_bottom > viewport.bottom() {
        y -= caret_bottom - viewport.bottom();
    } else if caret_top.y < viewport.top() {
        y += viewport.top() - caret_top.y;
    }
    let y = y.clamp(-scroll_handle.max_offset().y, px(0.));
    if (y - offset.y).abs() > px(0.5) {
        scroll_handle.set_offset(point(offset.x, y));
        window.request_animation_frame();
    }
}

struct InputElement {
    input: Entity<TextInput>,
}

impl InputElement {
    /// For a single-line field, the bounds the text is actually laid out
    /// at: the unwrapped line anchored `scroll_offset` left of the
    /// clipped viewport so the caret stays in view. `None` for wrapping
    /// fields, which lay out at their element bounds. Also reconciles the
    /// scroll for this frame, so the caller must prepaint at the returned
    /// bounds for index↔position math to agree with what is painted.
    fn single_line_text_bounds(
        &self,
        bounds: Bounds<Pixels>,
        layout_state: &mut InputLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let (focused, selection, whole_content_selected, previous_scroll) = {
            let input = self.input.read(cx);
            if input.mode != FieldMode::SingleLine {
                return None;
            }
            (
                input.is_visually_focused(window),
                (
                    input.selected_range.start,
                    input.cursor_offset(),
                    input.selected_range.end,
                ),
                !input.content.is_empty() && input.selected_range == (0..input.content.len()),
                input.scroll_offset,
            )
        };
        // Anchor the line at the natural origin first so index → position
        // can measure it; the definitive prepaint happens at the scrolled
        // origin returned from here.
        layout_state.text.prepaint(
            None,
            None,
            bounds,
            &mut layout_state.text_layout_state,
            window,
            cx,
        );
        let layout = layout_state.text.layout().clone();
        let x_for_index = |index: usize| {
            layout
                .position_for_index(index)
                .map_or(px(0.), |position| position.x - bounds.origin.x)
        };
        let text_width = x_for_index(layout.len());
        let scroll = if focused {
            let style = window.text_style();
            let font_id = window.text_system().resolve_font(&style.font());
            let font_size = style.font_size.to_pixels(window.rem_size());
            let em = window
                .text_system()
                .em_advance(font_id, font_size)
                .unwrap_or(px(8.));
            single_line_scroll(
                previous_scroll,
                bounds.size.width,
                em,
                text_width,
                (
                    x_for_index(selection.0),
                    x_for_index(selection.1),
                    x_for_index(selection.2),
                ),
                whole_content_selected,
            )
        } else {
            px(0.)
        };
        self.input
            .update(cx, |input, _| input.scroll_offset = scroll);
        Some(Bounds::new(
            point(bounds.origin.x - scroll, bounds.origin.y),
            size(bounds.size.width.max(text_width), bounds.size.height),
        ))
    }
}

struct InputLayoutState {
    text: StyledText,
    text_layout_state: (),
}

struct PrepaintState {
    cursor: Option<PaintQuad>,
}

/// Find-match washes layered into [`input_text_runs`]: every match gets
/// `match_color`, and the one navigation is on gets `active_color`, which also
/// wins over the selection wash so the current match keeps its identity while
/// selected — the way a find widget conventionally paints it.
struct SearchPaint<'a> {
    matches: &'a [Range<usize>],
    active: Option<&'a Range<usize>>,
    match_color: Hsla,
    active_color: Hsla,
}

impl SearchPaint<'static> {
    fn none() -> Self {
        Self {
            matches: &[],
            active: None,
            match_color: gpui::transparent_black(),
            active_color: gpui::transparent_black(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn input_text_runs(
    display_len: usize,
    base_run: TextRun,
    selected_range: Option<&Range<usize>>,
    marked_range: Option<&Range<usize>>,
    selection: SelectionColors,
    highlight: &[(Range<usize>, TokenClass)],
    token_color: impl Fn(TokenClass) -> Hsla,
    search: SearchPaint,
) -> Vec<TextRun> {
    let mut boundaries = vec![0, display_len];
    for range in [selected_range, marked_range].into_iter().flatten() {
        boundaries.push(range.start.min(display_len));
        boundaries.push(range.end.min(display_len));
    }
    for (range, _) in highlight {
        boundaries.push(range.start.min(display_len));
        boundaries.push(range.end.min(display_len));
    }
    for range in search.matches {
        boundaries.push(range.start.min(display_len));
        boundaries.push(range.end.min(display_len));
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    // Token and match lists are sorted and non-overlapping, and every one of
    // their edges is a boundary, so each window has exactly one candidate —
    // found by binary search, keeping this linear-ish in the token count
    // rather than quadratic.
    let covering_match = |start: usize, end: usize| -> bool {
        let index = search.matches.partition_point(|range| range.end <= start);
        search
            .matches
            .get(index)
            .is_some_and(|range| range.start <= start && range.end >= end)
    };

    boundaries
        .windows(2)
        .filter_map(|boundary| {
            let start = boundary[0];
            let end = boundary[1];
            let active_match = search
                .active
                .is_some_and(|range| range.start <= start && range.end >= end);
            let selected = !active_match
                && selected_range.is_some_and(|range| range.start < end && range.end > start);
            let color = if selected {
                selection.foreground
            } else {
                let token_index = highlight.partition_point(|(range, _)| range.end <= start);
                highlight
                    .get(token_index)
                    .filter(|(range, _)| range.start <= start && range.end >= end)
                    .map_or(base_run.color, |(_, class)| token_color(*class))
            };
            let background_color = if active_match {
                Some(search.active_color)
            } else if selected {
                Some(selection.background)
            } else if covering_match(start, end) {
                Some(search.match_color)
            } else {
                None
            };
            (start < end).then(|| TextRun {
                len: end - start,
                color,
                background_color,
                underline: marked_range
                    .filter(|range| range.start < end && range.end > start)
                    .map(|_| UnderlineStyle {
                        color: Some(if selected {
                            selection.foreground
                        } else {
                            base_run.color
                        }),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                ..base_run.clone()
            })
        })
        .collect()
}

impl Element for InputElement {
    type RequestLayoutState = InputLayoutState;
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let style = window.text_style();
        let theme = Theme::current(cx);
        let content_is_empty = content.is_empty();
        let (display_text, text_color, selected_range, marked_range) = if content_is_empty {
            (input.placeholder.clone(), theme.text_tertiary, None, None)
        } else {
            (
                content,
                style.color,
                Some(&input.selected_range),
                input.marked_range.as_ref(),
            )
        };
        let base_run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let syntax = SyntaxColors::from(&theme);
        let search = if content_is_empty {
            SearchPaint::none()
        } else {
            SearchPaint {
                matches: &input.search_matches,
                active: input
                    .active_search_match
                    .and_then(|index| input.search_matches.get(index)),
                match_color: theme.warning.opacity(0.22),
                active_color: theme.warning.opacity(0.5),
            }
        };
        let runs = input_text_runs(
            display_text.len(),
            base_run,
            selected_range,
            marked_range,
            theme.selection,
            if content_is_empty {
                &[]
            } else {
                &input.highlight
            },
            |class| syntax.color(class),
            search,
        );
        let mut text = StyledText::new(display_text).with_runs(runs);
        let (layout_id, text_layout_state) = text.request_layout(id, inspector_id, window, cx);
        (
            layout_id,
            InputLayoutState {
                text,
                text_layout_state,
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let text_bounds = self
            .single_line_text_bounds(bounds, layout_state, window, cx)
            .unwrap_or(bounds);
        layout_state.text.prepaint(
            None,
            None,
            text_bounds,
            &mut layout_state.text_layout_state,
            window,
            cx,
        );
        let theme = Theme::current(cx);
        let layout = layout_state.text.layout().clone();
        let (cursor_position, cursor, follow) = {
            let input = self.input.read(cx);
            let cursor = input.cursor_offset();
            let cursor_visible = cursor_should_be_visible(
                window.is_window_active(),
                input.focus_handle.is_focused(window),
                input.context_menu_preserves_visual_focus(),
                input.blink_cursor.read(cx).visible(),
            );
            // The caret's position feeds both its painted quad and the capped
            // viewport's follow below, so resolve it regardless of blink
            // phase or selection.
            let cursor_position = input
                .vertical_navigation
                .filter(|navigation| {
                    navigation.cursor_offset == cursor
                        && navigation.layout_width == layout.bounds().size.width
                })
                .map(|navigation| {
                    point(
                        layout.bounds().left() + navigation.cursor_x,
                        layout.bounds().top() + layout.line_height() * navigation.visual_row as f32,
                    )
                })
                .or_else(|| layout.position_for_index(cursor));
            let quad = (input.selected_range.is_empty() && cursor_visible)
                .then_some(cursor_position)
                .flatten()
                .map(|cursor_position| {
                    fill(
                        Bounds::new(cursor_position, size(px(1.5), layout.line_height())),
                        theme.accent,
                    )
                });
            let follow = input.auto_height.then(|| {
                (
                    (
                        cursor,
                        input.content.len(),
                        layout.bounds().size.width,
                        layout.line_height(),
                    ),
                    input.caret_reconciled,
                    input.scroll_handle.clone(),
                )
            });
            (cursor_position, quad, follow)
        };
        if let Some((follow_state, reconciled, scroll_handle)) = follow
            && reconciled != Some(follow_state)
        {
            if let Some(position) = cursor_position {
                follow_caret(position, layout.line_height(), &scroll_handle, window);
            }
            self.input
                .update(cx, |input, _| input.caret_reconciled = Some(follow_state));
        }
        PrepaintState { cursor }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let input = self.input.read(cx);
        let focus_handle = input.focus_handle.clone();
        let visually_focused = input.is_visually_focused(window);
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        // Element-level mouse listeners are hitbox-gated, so a drag that
        // leaves the field would freeze the selection at the border. Track
        // the drag window-level instead — like a native text view, the
        // selection keeps extending outside the bounds because
        // index_for_mouse_position clamps an outside point to the nearest
        // line edge (above maps to the start, below to the end).
        window.on_mouse_event({
            let input = self.input.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && input.read(cx).is_selecting {
                    input.update(cx, |input, cx| input.on_mouse_move(event, window, cx));
                }
            }
        });
        layout_state.text.paint(
            None,
            None,
            bounds,
            &mut layout_state.text_layout_state,
            &mut (),
            window,
            cx,
        );
        if visually_focused && let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }
        let text_layout = layout_state.text.layout().clone();
        self.input.update(cx, |input, _| {
            input.last_layout = Some(text_layout);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let input = cx.entity();
        let context_menu_input = input.clone();
        let scroll_handle = self.scroll_handle.clone();
        let padding_x = self.padding_x;
        let scrollbar = self
            .auto_height
            .then(|| scrollbar::vertical(&self.scroll_handle, &self.scrollbar_state));
        let field = div()
            .key_context("TextInput")
            .id("composer-field")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::paragraph_start))
            .on_action(cx.listener(Self::paragraph_end))
            .on_action(cx.listener(Self::paragraph_backward))
            .on_action(cx.listener(Self::paragraph_forward))
            .on_action(cx.listener(Self::move_to_previous_word))
            .on_action(cx.listener(Self::move_to_next_word))
            .on_action(cx.listener(Self::select_to_start))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::select_to_line_start))
            .on_action(cx.listener(Self::select_to_line_end))
            .on_action(cx.listener(Self::select_to_paragraph_start))
            .on_action(cx.listener(Self::select_to_paragraph_end))
            .on_action(cx.listener(Self::select_paragraph_backward))
            .on_action(cx.listener(Self::select_paragraph_forward))
            .on_action(cx.listener(Self::select_to_previous_word))
            .on_action(cx.listener(Self::select_to_next_word))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::delete_to_line_end))
            .on_action(cx.listener(Self::delete_to_paragraph_start))
            .on_action(cx.listener(Self::delete_to_paragraph_end))
            .on_action(cx.listener(Self::delete_to_previous_word))
            .on_action(cx.listener(Self::delete_to_next_word))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::submit_steer))
            .on_action(cx.listener(Self::clear_field))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_context_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .w_full()
            .text_color(theme.text)
            // Height is local; text metrics inherit from the owning surface.
            .when(self.auto_height, |field| {
                field
                    .min_h(px(24.0))
                    .max_h(AUTO_HEIGHT_MAX)
                    .overflow_y_scroll()
                    .track_scroll(&scroll_handle)
                    .px(padding_x)
            })
            // A single-line field never wraps: the overlong remainder slides
            // horizontally under this clipped viewport to follow the caret —
            // no scrollbar.
            .when(self.mode == FieldMode::SingleLine, |field| {
                field.whitespace_nowrap().overflow_hidden()
            })
            .child(InputElement { input });

        context_menu(
            div().w_full().child(field).children(scrollbar),
            "composer-context-menu",
            &self.context_menu,
            move |cx| {
                let (has_selection, has_content, all_selected) = {
                    let input = context_menu_input.read(cx);
                    let has_selection = !input.selected_range.is_empty();
                    let has_content = !input.content.is_empty();
                    let all_selected = has_content
                        && input.selected_range.start == 0
                        && input.selected_range.end == input.content.len();
                    (has_selection, has_content, all_selected)
                };
                let can_paste = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .is_some();

                // Call the editing methods directly rather than dispatching the
                // actions: by the time an item runs, focus is still unwinding
                // from the menu card, so a dispatch would have nowhere to land.
                let run = |input: &Entity<TextInput>,
                           action: fn(
                    &mut TextInput,
                    &mut Window,
                    &mut Context<TextInput>,
                )| {
                    let input = input.clone();
                    move |window: &mut Window, cx: &mut App| {
                        let focus = input.read(cx).focus_handle.clone();
                        window.focus(&focus, cx);
                        input.update(cx, |input, cx| action(input, window, cx));
                    }
                };

                vec![
                    MenuItem::new(
                        tr!("menu.cut"),
                        run(&context_menu_input, |input, window, cx| {
                            input.cut(&Cut, window, cx)
                        }),
                    )
                    .disabled(!has_selection),
                    MenuItem::new(
                        tr!("menu.copy"),
                        run(&context_menu_input, |input, window, cx| {
                            input.copy(&Copy, window, cx)
                        }),
                    )
                    .disabled(!has_selection),
                    MenuItem::new(
                        tr!("menu.paste"),
                        run(&context_menu_input, |input, window, cx| {
                            input.paste(&Paste, window, cx)
                        }),
                    )
                    .disabled(!can_paste),
                    MenuItem::Separator,
                    MenuItem::new(
                        tr!("menu.select_all"),
                        run(&context_menu_input, |input, window, cx| {
                            input.select_all(&SelectAll, window, cx)
                        }),
                    )
                    .disabled(!has_content || all_selected),
                ]
            },
        )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
