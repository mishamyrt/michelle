//! Read the active viewport after layout to paint the search divider.
use super::*;
use crate::ui::scrollbar::Scrollable;

pub(super) enum PaletteScroll {
    Results(ScrollHandle),
    List(ListState),
}

impl PaletteScroll {
    pub(super) fn scrolled(&self) -> bool {
        (match self {
            Self::Results(scroll) => scroll.scrolled(),
            Self::List(list) => list.scrolled(),
        }) > px(0.5)
    }
}

impl Michelle {
    pub(super) fn palette_scroll(&self) -> Option<PaletteScroll> {
        match self.command_palette.picker {
            Some(PalettePicker::Projects) => {
                let list = &self.project_picker_ui.list_state;
                (list.item_count() > 0).then(|| PaletteScroll::List(list.clone()))
            }
            Some(PalettePicker::Branches) => {
                self.branch_picker_ui.scroll_list().map(PaletteScroll::List)
            }
            Some(PalettePicker::Models) => (!self.model_picker_ui.rows.borrow().is_empty()
                && !self.model_picker_has_no_providers())
            .then(|| PaletteScroll::List(self.model_picker_ui.list_state.clone())),
            None if self.command_palette.view == CommandPaletteView::Chats => {
                (!self.command_palette.results.is_empty())
                    .then(|| PaletteScroll::List(self.command_palette.chat_list.clone()))
            }
            None if self.command_palette.showing_options(OptionMenu::Workspace) => self
                .command_palette
                .worktrees
                .scroll_list()
                .map(PaletteScroll::List),
            None => Some(PaletteScroll::Results(self.command_palette.scroll.clone())),
        }
    }
}
