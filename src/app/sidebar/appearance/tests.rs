use super::choices::DEFAULT_COLOR;
use super::*;

#[test]
fn icons_are_preloaded_and_searchable_in_both_languages() {
    let icons = matching_icons("");
    assert_eq!(icons.len(), 112);
    assert_eq!(icons.iter().collect::<HashSet<_>>().len(), icons.len());
    for key in icons {
        assert!(
            crate::ui::icons::sf_symbols::SYMBOLS.contains(&key),
            "{key}"
        );
    }
    assert_eq!(matching_icons("  ШРИФТ "), ["textformat"]);
    assert_eq!(matching_icons("Велосипед"), ["bicycle"]);
    assert_eq!(matching_icons("Shell"), ["terminal"]);
    assert_eq!(matching_icons("music.note"), ["music.note"]);
    assert!(matching_icons("missing-symbol").is_empty());
}

#[test]
fn unknown_and_reset_choices_use_defaults() {
    let mut state = PersistedState::empty();
    let id = Uuid::new_v4();
    let project = AppearanceTarget::Project(id);
    let folder = AppearanceTarget::Folder(Uuid::new_v4());
    for (target, key, fallback) in [
        (project, "terminal", DEFAULT_ICON),
        (folder, "green", DEFAULT_COLOR),
    ] {
        target.apply(&mut state, "unknown");
        assert_eq!(target.selected(&state), fallback);
        target.apply(&mut state, key);
        assert_eq!(target.selected(&state), key);
        target.apply(&mut state, fallback);
        assert_eq!(target.selected(&state), fallback);
    }
    project.apply(&mut state, "cube");
    assert!(state.project_icons.is_empty());
    assert!(state.sidebar_folder_colors.is_empty());
}

#[test]
fn sidebar_swatches_stay_legible_on_bundled_themes() {
    for definition in ThemeDefinition::bundled() {
        for theme in [definition.light, definition.dark] {
            assert_eq!(
                theme.sidebar_icon_color("unknown"),
                theme.sidebar_icon_color("gray")
            );
            let terminal = crate::theme::TerminalColors::new(theme);
            for (key, light, dark) in Theme::SIDEBAR_SWATCHES {
                let color = theme.sidebar_icon_color(key);
                let original = crate::theme::rgb_to_hsla(terminal.rgb(if theme.is_dark {
                    dark
                } else {
                    light
                }));
                let surfaces = [
                    theme.background,
                    theme.background.blend(theme.selection_neutral),
                    theme.background_raised,
                    theme.background_raised.blend(theme.selection_neutral),
                ];
                if surfaces
                    .iter()
                    .all(|&bg| crate::theme::contrast_ratio(bg, original) >= 3.0)
                {
                    assert_eq!(color, original, "{} {key}", definition.name);
                }
                for surface in surfaces {
                    let ratio = crate::theme::contrast_ratio(surface, color);
                    assert!(ratio >= 3.0, "{} {key} {ratio}", definition.name);
                }
            }
        }
    }
}

#[test]
fn grid_keys_respect_partial_rows_and_empty_search() {
    assert_eq!(grid_destination(0, 0, COLUMNS, "down"), None);
    assert_eq!(grid_destination(7, 11, COLUMNS, "down"), Some(10));
    assert_eq!(grid_destination(10, 11, COLUMNS, "up"), Some(2));
    assert_eq!(grid_destination(9, 11, COLUMNS, "down"), Some(9));
    assert_eq!(grid_destination(0, 11, COLUMNS, "end"), Some(10));
    assert_eq!(grid_destination(10, 11, COLUMNS, "home"), Some(0));
    assert_eq!(grid_destination(0, 8, COLUMNS, "left"), Some(0));
    assert_eq!(grid_destination(7, 8, COLUMNS, "right"), Some(7));
}

#[test]
fn project_symbol_and_color_change_and_reset_independently() {
    let mut state = PersistedState::empty();
    let id = Uuid::new_v4();
    let group = SidebarGroup::Project(id);
    let symbol = AppearanceTarget::Project(id);
    let color = AppearanceTarget::ProjectColor(id);
    let theme = Theme::light();
    let violet = theme.sidebar_icon_color("violet");
    let gray = theme.sidebar_icon_color("gray");
    assert_eq!(group.icon(&state, &theme), ("cube", gray));
    color.apply(&mut state, "violet");
    assert_eq!(group.icon(&state, &theme), ("cube", violet));
    symbol.apply(&mut state, "terminal");
    assert_eq!(group.icon(&state, &theme), ("terminal", violet));
    symbol.apply(&mut state, DEFAULT_ICON);
    assert_eq!(group.icon(&state, &theme), ("cube", violet));
    symbol.apply(&mut state, "star");
    color.apply(&mut state, DEFAULT_COLOR);
    assert!(state.project_icon_colors.is_empty());
    assert_eq!(group.icon(&state, &theme), ("star", gray));
    color.apply(&mut state, "missing");
    assert_eq!(group.icon(&state, &theme), ("star", gray));
}

#[gpui::test]
fn default_choices_lead_the_grid_and_all_colors_fit_in_one_row(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let id = Uuid::new_v4();
        let icons = AppearanceGrid::new(AppearanceTarget::Project(id), cx);
        assert_eq!(icons.choices[0], DEFAULT_ICON);
        for target in [
            AppearanceTarget::ProjectColor(id),
            AppearanceTarget::Folder(id),
        ] {
            let grid = AppearanceGrid::new(target, cx);
            assert_eq!(
                grid.choices,
                [
                    "gray", "blue", "violet", "pink", "red", "orange", "green", "teal"
                ]
            );
            let len = grid.choices.len();
            assert_eq!(grid.columns(), len);
            assert_eq!(grid_destination(0, len, grid.columns(), "down"), Some(0));
            assert_eq!(
                grid_destination(0, len, grid.columns(), "end"),
                Some(len - 1)
            );
        }
    });
}
