//! Cursor movement and selection over the current shaped text.

use super::*;

impl TextInput {
    pub(super) fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    pub(super) fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    pub(super) fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(false, false, cx);
    }

    pub(super) fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(true, false, cx);
    }

    pub(super) fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(false, true, cx);
    }

    pub(super) fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_vertically(true, true, cx);
    }

    /// Move or extend by one rendered row, not merely one newline-delimited
    /// line. This is the textarea convention: soft wraps count, and the
    /// original x goal survives a shorter row between two longer ones.
    fn move_vertically(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        if self.mode == FieldMode::SingleLine {
            self.vertical_navigation = None;
            if extend {
                // The field is one row, so there is no row to step to, but a
                // native one-line field still extends to its own end here.
                let edge = if down { self.content.len() } else { 0 };
                if self.cursor_offset() == edge {
                    cx.propagate();
                } else {
                    self.select_to(edge, cx);
                }
                return;
            }
            cx.propagate();
            return;
        }

        // Extending grows from the moving end of the selection; a plain move
        // collapses to the near edge of whatever is selected.
        let anchor = if extend {
            self.cursor_offset()
        } else if down {
            self.selected_range.end
        } else {
            self.selected_range.start
        };
        let Some(layout) = self
            .last_layout
            .as_ref()
            .filter(|layout| layout.len() == self.content.len())
        else {
            // The field normally has a current layout whenever it can receive
            // a key. If an edit and this action race the next paint, let an
            // enclosing surface handle the arrow rather than navigating with
            // stale geometry.
            self.vertical_navigation = None;
            cx.propagate();
            return;
        };
        let row_count = visual_row_count(layout);
        if row_count == 0 {
            cx.propagate();
            return;
        }

        let bounds = layout.bounds();
        let layout_width = bounds.size.width;
        let continuing = if extend || self.selected_range.is_empty() {
            self.vertical_navigation.filter(|navigation| {
                navigation.cursor_offset == anchor
                    && navigation.layout_width == layout_width
                    && navigation.visual_row < row_count
            })
        } else {
            None
        };
        let (current_row, goal_x) = if let Some(navigation) = continuing {
            (navigation.visual_row, navigation.goal_x)
        } else {
            let Some(position) = layout.position_for_index(anchor) else {
                self.vertical_navigation = None;
                cx.propagate();
                return;
            };
            let row = ((position.y - bounds.top()) / layout.line_height()) as usize;
            (row.min(row_count - 1), position.x - bounds.left())
        };
        let target_row = if down {
            (current_row + 1).min(row_count - 1)
        } else {
            current_row.saturating_sub(1)
        };

        // Past the first or last row the caret has nowhere to step, but a
        // selection keeps going to the field's own edge, as native does.
        if extend && target_row == current_row {
            let edge = if down { self.content.len() } else { 0 };
            if self.cursor_offset() == edge {
                cx.propagate();
            } else {
                self.select_to(edge, cx);
            }
            return;
        }

        let Some((offset, cursor_x)) = visual_row_offset_for_x(layout, target_row, goal_x) else {
            self.vertical_navigation = None;
            cx.propagate();
            return;
        };

        let previous_range = self.selected_range.clone();
        let previous_row = continuing.map(|navigation| navigation.visual_row);
        if extend {
            self.extend_selection_to(offset);
        } else {
            self.selected_range = offset..offset;
            self.selection_reversed = false;
        }
        self.vertical_navigation = Some(VerticalNavigation {
            goal_x,
            visual_row: target_row,
            cursor_x,
            cursor_offset: self.cursor_offset(),
            layout_width,
        });
        self.pause_blink_cursor(cx);
        cx.notify();

        // Match Zed/native controls at the boundary: if neither the text
        // selection nor its soft-wrap affinity moved, an enclosing surface
        // gets a chance to use the arrow.
        if previous_range == self.selected_range && previous_row == Some(target_row) {
            cx.propagate();
        }
    }

    pub(super) fn line_start(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to_row_edge(false, false, cx);
    }

    pub(super) fn line_end(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to_row_edge(true, false, cx);
    }

    pub(super) fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to_row_edge(false, true, cx);
    }

    pub(super) fn select_to_line_end(
        &mut self,
        _: &SelectToLineEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to_row_edge(true, true, cx);
    }

    /// Move or extend to the near end of the rendered row holding the caret,
    /// counting a soft wrap as a row the way the vertical motion above does.
    pub(super) fn move_to_row_edge(&mut self, to_end: bool, extend: bool, cx: &mut Context<Self>) {
        let Some((offset, affinity)) = self.row_edge(to_end) else {
            // One row, or no layout to consult: fall back to the hard line
            // breaks, which need no geometry and are never wider than a row.
            let offset = if to_end {
                self.hard_line_end()
            } else {
                self.hard_line_start()
            };
            if extend {
                self.select_to(offset, cx);
            } else {
                self.move_to(offset, cx);
            }
            return;
        };
        if extend {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
        // Both calls above drop the soft-wrap affinity, and a caret landing on
        // a wrap boundary belongs to the row it was sent to rather than the
        // one that boundary is shared with. Restore it for the paint.
        if self.cursor_offset() == offset {
            self.vertical_navigation = Some(affinity);
        }
    }

    /// Byte offset of one end of the caret's rendered row, with the affinity
    /// that pins it to that row. `None` when the row is the whole field.
    pub(super) fn row_edge(&self, to_end: bool) -> Option<(usize, VerticalNavigation)> {
        if self.mode == FieldMode::SingleLine {
            return None;
        }
        let layout = self
            .last_layout
            .as_ref()
            .filter(|layout| layout.len() == self.content.len())?;
        let row_count = visual_row_count(layout);
        if row_count == 0 {
            return None;
        }
        let bounds = layout.bounds();
        let layout_width = bounds.size.width;
        let cursor = self.cursor_offset();
        // An earlier vertical motion already knows which row the caret is on,
        // which is the one answer a wrap boundary cannot be read back from.
        let row = self
            .vertical_navigation
            .filter(|navigation| {
                navigation.cursor_offset == cursor
                    && navigation.layout_width == layout_width
                    && navigation.visual_row < row_count
            })
            .map(|navigation| navigation.visual_row)
            .or_else(|| {
                let position = layout.position_for_index(cursor)?;
                let row = ((position.y - bounds.top()) / layout.line_height()) as usize;
                Some(row.min(row_count - 1))
            })?;
        let goal_x = if to_end { layout_width } else { px(0.) };
        let (offset, cursor_x) = visual_row_offset_for_x(layout, row, goal_x)?;
        Some((
            offset,
            VerticalNavigation {
                goal_x: cursor_x,
                visual_row: row,
                cursor_x,
                cursor_offset: offset,
                layout_width,
            },
        ))
    }

    /// ctrl-a: AppKit's `moveToBeginningOfParagraph:`. It stops at the start
    /// of the caret's own paragraph and stays there on a repeat.
    pub(super) fn paragraph_start(
        &mut self,
        _: &ParagraphStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to(self.hard_line_start(), cx);
    }

    pub(super) fn paragraph_end(
        &mut self,
        _: &ParagraphEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to(self.hard_line_end(), cx);
    }

    pub(super) fn select_to_paragraph_start(
        &mut self,
        _: &SelectToParagraphStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.hard_line_start(), cx);
    }

    pub(super) fn select_to_paragraph_end(
        &mut self,
        _: &SelectToParagraphEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.hard_line_end(), cx);
    }

    /// alt-up: AppKit's `moveParagraphBackward:`, which steps to the previous
    /// paragraph when the caret already sits at a start.
    pub(super) fn paragraph_backward(
        &mut self,
        _: &ParagraphBackward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to(self.paragraph_start_offset(), cx);
    }

    pub(super) fn paragraph_forward(
        &mut self,
        _: &ParagraphForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_to(self.paragraph_end_offset(), cx);
    }

    pub(super) fn select_paragraph_backward(
        &mut self,
        _: &SelectParagraphBackward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.paragraph_start_offset(), cx);
    }

    pub(super) fn select_paragraph_forward(
        &mut self,
        _: &SelectParagraphForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.paragraph_end_offset(), cx);
    }

    /// Start of the newline-delimited paragraph holding the caret, or of the
    /// one before it when the caret already sits at a start — repeating the
    /// chord has to keep moving.
    pub(super) fn paragraph_start_offset(&self) -> usize {
        let cursor = self.cursor_offset();
        let before = &self.content[..cursor];
        match before.rfind('\n') {
            Some(index) if index + 1 < cursor => index + 1,
            Some(index) => before[..index].rfind('\n').map_or(0, |index| index + 1),
            None => 0,
        }
    }

    /// Start of the newline-delimited line holding the caret, with no
    /// stepping to the previous one: the kill and fallback bound.
    pub(super) fn hard_line_start(&self) -> usize {
        self.content[..self.cursor_offset()]
            .rfind('\n')
            .map_or(0, |index| index + 1)
    }

    /// End of the newline-delimited line holding the caret, the offset of its
    /// `\n` or the end of the field.
    pub(super) fn hard_line_end(&self) -> usize {
        let cursor = self.cursor_offset();
        self.content[cursor..]
            .find('\n')
            .map_or(self.content.len(), |index| cursor + index)
    }

    /// End of the paragraph holding the caret, or of the next one when the
    /// caret already sits at an end.
    pub(super) fn paragraph_end_offset(&self) -> usize {
        let cursor = self.cursor_offset();
        match self.content[cursor..].find('\n') {
            Some(0) => {
                let next = cursor + 1;
                self.content[next..]
                    .find('\n')
                    .map_or(self.content.len(), |index| next + index)
            }
            Some(index) => cursor + index,
            None => self.content.len(),
        }
    }

    pub(super) fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    pub(super) fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    pub(super) fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    pub(super) fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    pub(super) fn move_to_previous_word(
        &mut self,
        _: &MoveToPreviousWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = if self.selected_range.is_empty() {
            previous_word_boundary(&self.content, self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(offset, cx);
    }

    pub(super) fn move_to_next_word(
        &mut self,
        _: &MoveToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = if self.selected_range.is_empty() {
            next_word_boundary(&self.content, self.cursor_offset())
        } else {
            self.selected_range.end
        };
        self.move_to(offset, cx);
    }

    pub(super) fn select_to_start(
        &mut self,
        _: &SelectToStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(0, cx);
    }

    pub(super) fn select_to_end(
        &mut self,
        _: &SelectToEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.content.len(), cx);
    }

    pub(super) fn select_to_previous_word(
        &mut self,
        _: &SelectToPreviousWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(
            previous_word_boundary(&self.content, self.cursor_offset()),
            cx,
        );
    }

    pub(super) fn select_to_next_word(
        &mut self,
        _: &SelectToNextWord,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(next_word_boundary(&self.content, self.cursor_offset()), cx);
    }
}

pub(super) fn visual_row_count(layout: &TextLayout) -> usize {
    layout
        .line_layouts()
        .iter()
        .map(|line| line.wrap_boundaries().len() + 1)
        .sum()
}

/// Resolve the closest caret offset on one rendered row for a desired x.
/// GPUI's whole-text `position_for_index` intentionally gives a soft-wrap
/// boundary to the preceding row, so this works against the concrete wrapped
/// row and returns its unambiguous caret x as well as the byte offset.
fn visual_row_offset_for_x(
    layout: &TextLayout,
    visual_row: usize,
    goal_x: Pixels,
) -> Option<(usize, Pixels)> {
    let line_height = layout.line_height();
    let mut first_visual_row = 0;
    let mut first_byte = 0;

    for line in layout.line_layouts() {
        let line_row_count = line.wrap_boundaries().len() + 1;
        if visual_row < first_visual_row + line_row_count {
            let row_in_line = visual_row - first_visual_row;
            let local_offset = line
                .closest_index_for_position(
                    point(goal_x, line_height * (row_in_line as f32 + 0.5)),
                    line_height,
                )
                .unwrap_or_else(|offset| offset);
            let row_start = row_in_line
                .checked_sub(1)
                .and_then(|boundary_index| line.wrap_boundaries().get(boundary_index))
                .map(|boundary| {
                    line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index
                })
                .unwrap_or(0);
            let cursor_x = line.unwrapped_layout.x_for_index(local_offset)
                - line.unwrapped_layout.x_for_index(row_start);
            return Some((first_byte + local_offset, cursor_x));
        }
        first_visual_row += line_row_count;
        // TextLayout separates its newline-delimited shaped lines by the one
        // source byte occupied by `\n`.
        first_byte += line.len() + 1;
    }
    None
}
