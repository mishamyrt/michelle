//! Desktop-only sidebar presentation. Stored names must resolve to preloaded symbols.
use super::*;
use crate::ui::{SearchPalette, focus_dialog_input, sf_icon};
use gpui::{Anchor, anchored, deferred};

const COLUMNS: usize = 8;
const CELL: f32 = 34.0;
const VISIBLE_ROWS: usize = 6;
const GRID_INSET: f32 = 11.0;

mod choices;
mod grid;
use grid::IconViewport;
#[cfg(test)]
mod tests;

pub(super) use choices::AppearanceTarget;
use choices::{DEFAULT_ICON, ICONS, color_label, matching_icons};

pub(in crate::app) struct AppearancePicker {
    anchor: Bounds<Pixels>,
    search: Option<Entity<TextInput>>,
    primary: AppearanceGrid,
    colors: Option<AppearanceGrid>,
    panel: FocusHandle,
    _subscriptions: Vec<gpui::Subscription>,
}

struct AppearanceGrid {
    target: AppearanceTarget,
    choices: Vec<&'static str>,
    cells: Vec<FocusHandle>,
    viewport: Option<IconViewport>,
}

impl AppearanceGrid {
    fn new(target: AppearanceTarget, cx: &mut App) -> Self {
        let choices = match target {
            AppearanceTarget::Project(_) => matching_icons(""),
            _ => Theme::SIDEBAR_SWATCHES.map(|entry| entry.0).to_vec(),
        };
        Self {
            target,
            viewport: matches!(target, AppearanceTarget::Project(_))
                .then(|| IconViewport::new(choices.len(), cx)),
            cells: (0..choices.len()).map(|_| cx.focus_handle()).collect(),
            choices,
        }
    }

    fn columns(&self) -> usize {
        if self.viewport.is_some() {
            COLUMNS
        } else {
            self.choices.len()
        }
    }

    fn focused_index(&self, window: &Window) -> Option<usize> {
        self.cells[..self.choices.len()]
            .iter()
            .position(|focus| focus.is_focused(window))
    }
}

pub(super) fn appearance_item(
    owner: WeakEntity<Michelle>,
    target: AppearanceTarget,
    bounds: Option<Bounds<Pixels>>,
) -> MenuItem {
    MenuItem::new(tr!("sidebar.appearance"), move |window, cx| {
        let _ = owner.update(cx, |this, cx| {
            let anchor =
                bounds.unwrap_or_else(|| Bounds::new(window.mouse_position(), Default::default()));
            this.open_sidebar_appearance(target, anchor, window, cx);
        });
    })
    .icon("paintpalette.fill")
}

impl Michelle {
    fn open_sidebar_appearance(
        &mut self,
        target: AppearanceTarget,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.focus_handle();
        let mut subscriptions = vec![cx.on_focus_out(&panel, window, |this, _, _, cx| {
            this.sidebar_ui.appearance = None;
            cx.notify();
        })];
        let search = matches!(target, AppearanceTarget::Project(_)).then(|| {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .tab_stop()
                    .placeholder(tr!("sidebar.search_icons"))
            });
            subscriptions.push(cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Edited)
                    && let Some(picker) = &mut this.sidebar_ui.appearance
                {
                    let grid = &mut picker.primary;
                    grid.choices = matching_icons(input.read(cx).content());
                    if let Some(viewport) = &mut grid.viewport {
                        viewport.filter(grid.choices.len());
                    }
                    cx.notify();
                }
            }));
            input
        });
        let primary = AppearanceGrid::new(target, cx);
        let selected = target.selected(&self.state);
        if let Some(viewport) = &primary.viewport
            && let Some(index) = primary.choices.iter().position(|&key| key == selected)
        {
            viewport.show_initial(index);
        }
        let colors = match target {
            AppearanceTarget::Project(id) => {
                Some(AppearanceGrid::new(AppearanceTarget::ProjectColor(id), cx))
            }
            _ => None,
        };
        let focus = if let Some(input) = &search {
            input.read(cx).focus()
        } else {
            let index = primary
                .choices
                .iter()
                .position(|&name| name == selected)
                .unwrap_or(0);
            primary.cells[index].clone()
        };
        let identity = panel.clone();
        self.sidebar_ui.appearance = Some(AppearancePicker {
            anchor,
            search,
            primary,
            colors,
            panel,
            _subscriptions: subscriptions,
        });
        focus_dialog_input(window, cx, focus, move |this, _| {
            this.sidebar_ui
                .appearance
                .as_ref()
                .is_some_and(|picker| picker.panel == identity)
        });
        cx.notify();
    }

    fn close_sidebar_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.sidebar_ui.appearance.take() {
            self.focus_sidebar_row(picker.primary.target.row(), window, cx);
            cx.notify();
        }
    }

    fn choose_sidebar_appearance(
        &mut self,
        target: AppearanceTarget,
        choice: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        target.apply(&mut self.state, choice);
        if let Err(error) = self.store.save_app_files(&self.state) {
            self.show_toast(tr!("errors.save_local_state", error = error.to_string()));
        }
        if matches!(target, AppearanceTarget::Folder(_)) {
            self.close_sidebar_appearance(window, cx);
        } else {
            cx.notify();
        }
    }

    pub(in crate::app) fn render_sidebar_appearance(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.sidebar_ui.appearance.as_ref()?;
        let theme = Theme::current(cx);
        let surface = if let Some(search) = &picker.search {
            SearchPalette::new(search.clone()).build_window(&theme)
        } else {
            SearchPalette::surface(&theme).shadow(SearchPalette::window_shadow(&theme))
        };
        let card = surface
            .w(px(COLUMNS as f32 * CELL + 2.0 * GRID_INSET))
            .id("sidebar-appearance")
            .occlude()
            .track_focus(&picker.panel)
            .tab_group()
            .tab_stop(false)
            .key_context("MichelleMenu")
            .on_action(cx.listener(|this, _: &DismissMenu, window, cx| {
                this.close_sidebar_appearance(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectNextEntry, window, cx| {
                this.focus_appearance_choice(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousEntry, window, cx| {
                this.focus_appearance_choice(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectNextTab, window, cx| {
                this.tab_appearance(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousTab, window, cx| {
                this.tab_appearance(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ConfirmEntry, window, cx| {
                let Some(picker) = &this.sidebar_ui.appearance else {
                    return;
                };
                if picker.primary.choices.len() == ICONS.len() {
                    this.focus_appearance_choice(false, window, cx);
                } else if let Some(&first) = picker.primary.choices.first() {
                    this.choose_sidebar_appearance(picker.primary.target, first, window, cx);
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.sidebar_ui.appearance = None;
                cx.notify();
            }))
            .child(self.appearance_content(picker, cx));
        Some(
            deferred(
                anchored()
                    .attach(picker.anchor, Anchor::TopRight)
                    .offset(point(px(4.0), px(0.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn appearance_content(&self, picker: &AppearancePicker, cx: &mut Context<Self>) -> Div {
        let theme = Theme::current(cx);
        let inset = px(GRID_INSET - SearchPalette::INSET);
        let body = div().flex().flex_col().gap(px(8.0)).px(inset).pb(inset);
        let Some(colors) = &picker.colors else {
            return body
                .pt(inset)
                .child(
                    div()
                        .pl(px(4.0))
                        .text_style(TextStyle::BODY.bold())
                        .child(tr!("sidebar.folder_color")),
                )
                .child(self.appearance_grid(&picker.primary, "folder-color", cx));
        };

        body.pt(px(SearchPalette::RESULTS_GAP))
            .child(self.appearance_grid(&picker.primary, "project-icon", cx))
            .child(div().h(px(1.0)).bg(theme.separator))
            .child(self.appearance_grid(colors, "project-color", cx))
    }

    fn focus_appearance_choice(&self, last: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.sidebar_ui.appearance else {
            return;
        };
        let grid = &picker.primary;
        if !grid.choices.is_empty() {
            picker.focus(
                &grid.cells[if last { grid.choices.len() - 1 } else { 0 }],
                window,
                cx,
            );
        } else if let Some(colors) = &picker.colors {
            picker.focus(&colors.cells[0], window, cx);
        }
    }

    fn tab_appearance(&self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &self.sidebar_ui.appearance else {
            return;
        };
        let mut stops = Vec::with_capacity(3);
        if let Some(search) = &picker.search {
            stops.push(search.read(cx).focus());
        }
        for grid in std::iter::once(&picker.primary).chain(&picker.colors) {
            if !grid.choices.is_empty() {
                let index = grid.focused_index(window).unwrap_or(0);
                stops.push(grid.cells[index].clone());
            }
        }
        let current = stops
            .iter()
            .position(|stop| stop.is_focused(window))
            .unwrap_or(0);
        let next = if reverse {
            current + stops.len() - 1
        } else {
            current + 1
        };
        picker.focus(&stops[next % stops.len()], window, cx);
    }

    fn appearance_grid_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &self.sidebar_ui.appearance else {
            return;
        };
        let Some((grid, index)) = std::iter::once(&picker.primary)
            .chain(&picker.colors)
            .find_map(|grid| grid.focused_index(window).map(|index| (grid, index)))
        else {
            return;
        };
        let key = event.keystroke.key.as_str();
        let len = grid.choices.len();
        let columns = grid.columns();
        if key == "up"
            && index < columns
            && let Some(search) = &picker.search
        {
            if matches!(grid.target, AppearanceTarget::ProjectColor(_))
                && !picker.primary.choices.is_empty()
            {
                let last = picker.primary.choices.len() - 1;
                picker.focus(
                    &picker.primary.cells[(last / COLUMNS * COLUMNS + index).min(last)],
                    window,
                    cx,
                );
            } else {
                picker.focus(&search.read(cx).focus(), window, cx);
            }
        } else if key == "down"
            && matches!(grid.target, AppearanceTarget::Project(_))
            && index / COLUMNS == (len - 1) / COLUMNS
            && let Some(colors) = &picker.colors
        {
            picker.focus(&colors.cells[index % COLUMNS], window, cx);
        } else if let Some(next) = grid_destination(index, len, columns, key) {
            picker.focus(&grid.cells[next], window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }
}

fn grid_destination(index: usize, len: usize, columns: usize, key: &str) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match key {
        "left" => index.saturating_sub(1),
        "right" => (index + 1).min(last),
        "up" => index.checked_sub(columns).unwrap_or(index),
        "down" if index / columns < last / columns => (index + columns).min(last),
        "down" => index,
        "home" => 0,
        "end" => last,
        _ => return None,
    })
}
