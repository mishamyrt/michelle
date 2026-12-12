use std::{
    fs, io,
    path::Path,
    sync::{Arc, LazyLock},
};

use anyhow::Context as _;
use gpui::{App, Global, Window, WindowAppearance};
use michelle_client::persistence::AppSettings;
use serde::Deserialize;

mod colors;
mod contrast;
mod delete;
mod import;
mod oklch;
mod palette;
mod terminal;

pub use crate::ui::sp;
pub use colors::{SelectionColors, Theme};
pub(crate) use contrast::{contrast_ratio, contrast_text};
pub(crate) use delete::delete_theme;
pub(crate) use import::import_theme;
use palette::Palette;
use terminal::TerminalPalette;
pub(crate) use terminal::{TerminalColors, rgb_to_hsla};

pub use michelle_client::theme::ThemePreference;

fn resolves_to_dark(preference: ThemePreference, system_appearance: WindowAppearance) -> bool {
    match preference {
        ThemePreference::System => matches!(
            system_appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
    }
}

fn native_override(preference: ThemePreference) -> Option<bool> {
    match preference {
        ThemePreference::System => None,
        ThemePreference::Light => Some(false),
        ThemePreference::Dark => Some(true),
    }
}

/// The settings key is a user filename, a bundled ID, or None for System.
#[derive(Clone, Debug)]
pub struct ThemeDefinition {
    pub file: Option<String>,
    pub name: String,
    pub light: Theme,
    pub dark: Theme,
    has_light: bool,
    has_dark: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    name: String,
    light: Option<Palette>,
    dark: Option<Palette>,
}

impl ThemeFile {
    fn resolve(self, defaults: Option<&ThemeDefinition>) -> anyhow::Result<ThemeDefinition> {
        let name = self.name.trim().to_owned();
        anyhow::ensure!(!name.is_empty(), "theme name must not be empty");
        anyhow::ensure!(
            self.light.is_some() || self.dark.is_some(),
            "theme must supply a color scheme"
        );

        let resolve_scheme = |palette: Option<Palette>, is_dark| match palette {
            Some(palette) => palette.resolve(is_dark),
            None => defaults
                .map(|definition| {
                    if is_dark {
                        definition.dark
                    } else {
                        definition.light
                    }
                })
                .context("built-in scheme is missing"),
        };
        Ok(ThemeDefinition {
            file: None,
            name,
            has_light: self.light.is_some(),
            has_dark: self.dark.is_some(),
            light: resolve_scheme(self.light, false).context("invalid [light] scheme")?,
            dark: resolve_scheme(self.dark, true).context("invalid [dark] scheme")?,
        })
    }
}

fn builtin() -> &'static ThemeDefinition {
    static BUILTIN: LazyLock<ThemeDefinition> = LazyLock::new(|| {
        let file: ThemeFile = toml::from_str(include_str!("../assets/themes/michelle.toml"))
            .expect("valid bundled theme TOML");
        file.resolve(None).expect("complete bundled theme")
    });
    &BUILTIN
}

impl Default for ThemeDefinition {
    fn default() -> Self {
        builtin().clone()
    }
}

impl ThemeDefinition {
    fn parse(source: &str) -> anyhow::Result<Self> {
        toml::from_str::<ThemeFile>(source)?.resolve(Some(builtin()))
    }

    pub(crate) fn is_custom(&self) -> bool {
        self.file
            .as_deref()
            .is_some_and(|id| !id.starts_with("builtin/"))
    }

    pub(crate) fn supports(&self, dark: bool) -> bool {
        if dark { self.has_dark } else { self.has_light }
    }

    pub(crate) fn colors(&self, dark: bool) -> Theme {
        if dark { self.dark } else { self.light }
    }

    pub(crate) fn selected<'a>(themes: &'a [Self], settings: &AppSettings, dark: bool) -> &'a Self {
        let key = if dark {
            &settings.dark_theme
        } else {
            &settings.light_theme
        };
        themes
            .iter()
            .find(|theme| theme.file == *key && theme.supports(dark))
            .unwrap_or(&themes[0])
    }

    pub(crate) fn resolve(
        themes: &[Self],
        settings: &AppSettings,
        appearance: WindowAppearance,
    ) -> Theme {
        let dark = resolves_to_dark(settings.theme, appearance);
        Self::selected(themes, settings, dark).colors(dark)
    }

    pub(crate) fn bundled() -> Vec<Self> {
        let mut themes = vec![Self::default()];
        for (key, source) in [
            ("sunroom", include_str!("../assets/themes/sunroom.toml")),
            (
                "breakwater",
                include_str!("../assets/themes/breakwater.toml"),
            ),
            (
                "fern-grove",
                include_str!("../assets/themes/fern-grove.toml"),
            ),
            ("orbit", include_str!("../assets/themes/orbit.toml")),
            ("rosewood", include_str!("../assets/themes/rosewood.toml")),
        ] {
            let mut theme = Self::parse(source).expect("valid bundled theme");
            // A slash cannot occur in a user theme filename.
            theme.file = Some(format!("builtin/{key}"));
            themes.push(theme);
        }
        themes
    }

    pub(crate) fn insert_custom(themes: &mut Vec<Self>, theme: Self) {
        debug_assert!(theme.is_custom());
        themes.retain(|other| other.file != theme.file);
        let index = themes
            .partition_point(|other| !other.is_custom() || other.custom_order(&theme).is_lt());
        themes.insert(index, theme);
    }

    fn custom_order(&self, other: &Self) -> std::cmp::Ordering {
        self.name.cmp(&other.name).then(self.file.cmp(&other.file))
    }

    fn load_directory(directory: &Path) -> io::Result<Vec<Self>> {
        fs::create_dir_all(directory)?;
        let mut themes = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("toml")
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let Some(file) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            match fs::read_to_string(&path)
                .map_err(anyhow::Error::from)
                .and_then(|source| Self::parse(&source))
            {
                Ok(mut theme) => {
                    theme.file = Some(file.to_owned());
                    themes.push(theme);
                }
                Err(error) => eprintln!("could not load theme {}: {error:#}", path.display()),
            }
        }
        themes.sort_by(Self::custom_order);
        Ok(themes)
    }
}

fn theme_directory() -> io::Result<std::path::PathBuf> {
    dirs::data_dir()
        .map(|directory| directory.join("Michelle/themes"))
        .ok_or_else(|| io::Error::other("Application Support directory is unavailable"))
}

/// Called once on a background worker at startup; rendering reads the result.
pub fn load_themes() -> Vec<ThemeDefinition> {
    let loaded =
        theme_directory().and_then(|directory| ThemeDefinition::load_directory(&directory));
    match loaded {
        Ok(themes) => themes,
        Err(error) => {
            eprintln!("could not load themes: {error}");
            Vec::new()
        }
    }
}

/// Shared by the parser threads, including terminals hidden behind other tabs.
pub(crate) type TerminalTheme = Arc<arc_swap::ArcSwap<TerminalColors>>;

struct ActiveTheme {
    terminal: TerminalTheme,
    theme: Theme,
    generation: u64,
}

impl Global for ActiveTheme {}

impl Theme {
    pub fn current(cx: &App) -> Self {
        cx.try_global::<ActiveTheme>()
            .map_or_else(Self::dark, |active| active.theme)
    }

    pub(crate) fn terminal(cx: &App) -> TerminalTheme {
        cx.global::<ActiveTheme>().terminal.clone()
    }

    pub fn generation(cx: &App) -> u64 {
        cx.try_global::<ActiveTheme>()
            .map_or(0, |active| active.generation)
    }
}

pub(crate) fn set_theme(theme: Theme, cx: &mut App) {
    let generation = Theme::generation(cx).wrapping_add(1);
    let colors = TerminalColors::new(theme);
    if cx.has_global::<ActiveTheme>() {
        let active = cx.global_mut::<ActiveTheme>();
        active.theme = theme;
        active.generation = generation;
        active.terminal.store(Arc::new(colors));
    } else {
        cx.set_global(ActiveTheme {
            theme,
            generation,
            terminal: Arc::new(arc_swap::ArcSwap::from_pointee(colors)),
        });
    }
}

/// Resolve and publish the startup theme, before any window exists.
pub fn init(cx: &mut App) {
    let system_appearance = cx.window_appearance();
    let theme = if resolves_to_dark(ThemePreference::System, system_appearance) {
        Theme::dark()
    } else {
        Theme::light()
    };
    set_theme(theme, cx);
}

pub fn apply_theme_preference(
    settings: &AppSettings,
    themes: &[ThemeDefinition],
    animate: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let preference = settings.theme;
    let target_dark = resolves_to_dark(preference, cx.window_appearance());
    let light = ThemeDefinition::selected(themes, settings, false).light;
    let dark = ThemeDefinition::selected(themes, settings, true).dark;
    let apply = move |window: &mut Window, cx: &mut App| {
        let theme = if resolves_to_dark(preference, cx.window_appearance()) {
            dark
        } else {
            light
        };
        set_theme(theme, cx);
        let appearance = native_override(preference);
        apply_window_theme(window, appearance, theme);
        let current = window.window_handle();
        cx.defer(move |cx| {
            for handle in cx.windows().into_iter().filter(|handle| *handle != current) {
                let _ = handle.update(cx, |_, window, _| {
                    apply_window_theme(window, appearance, theme);
                });
            }
        });
    };
    crate::platform::theme_transition::apply(
        window,
        cx,
        (animate && target_dark != Theme::current(cx).is_dark).then_some(target_dark),
        apply,
    );
}

fn apply_window_theme(window: &mut Window, appearance: Option<bool>, theme: Theme) {
    crate::platform::set_window_appearance(window, appearance);
    crate::platform::configure_sidebar_material(window, theme.is_dark, theme.material_tint);
    window.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::TokenClass;
    use gpui::rgb;

    const EXAMPLE: &str = include_str!("../docs/themes/example.toml");

    #[gpui::test]
    fn applying_a_theme_updates_the_active_colors_and_generation(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert_eq!(Theme::current(cx), Theme::dark());
            assert_eq!(Theme::generation(cx), 0);
            let definition = ThemeDefinition::parse(EXAMPLE).unwrap();

            set_theme(definition.light, cx);
            assert_eq!(Theme::current(cx), definition.light);
            let generation = Theme::generation(cx);
            assert_eq!(generation, 1);

            let terminal = Theme::terminal(cx);
            set_theme(definition.dark, cx);
            assert_eq!(terminal.load().background, definition.dark.background);
            assert_eq!(Theme::current(cx), definition.dark);
            assert_eq!(Theme::generation(cx), generation + 1);
        });
    }

    #[test]
    fn complete_palettes_resolve_independently_of_system_appearance() {
        let theme = ThemeDefinition::parse(EXAMPLE).unwrap();
        assert_eq!(theme.name, "Example");
        assert!(!theme.light.is_dark);
        assert!(theme.dark.is_dark);
        assert_eq!(theme.light.background, rgb(0xF6F5F6).into());
        assert_eq!(theme.dark.background, rgb(0x0D1117).into());
        assert_eq!(
            TerminalColors::new(theme.dark).background,
            theme.dark.background
        );
        assert_eq!(theme.dark.text, rgb(0xE6EDF3).into());
        assert_eq!(theme.dark.accent, rgb(0x2F81F7).into());
        let terminal = TerminalColors::new(theme.dark);
        assert_eq!(terminal.palette.cursor_text, rgb(0xEFF8FF).into());
        assert_eq!(terminal.selection.background, theme.dark.text);
        assert_eq!(terminal.selection.foreground, theme.dark.background);
        assert_eq!(rgb_to_hsla(terminal.rgb(1)), rgb(0xFF7B72).into());
        for (scheme, offset) in [(theme.light, 0), (theme.dark, 8)] {
            let terminal = TerminalColors::new(scheme);
            assert_eq!(scheme.accent, terminal.palette.cursor);
            assert_eq!(scheme.menu_selection.foreground, gpui::white());
            assert!(
                contrast_ratio(
                    scheme.menu_selection.background,
                    scheme.menu_selection.foreground
                ) >= 4.5
            );
            assert_eq!(scheme.selection, terminal.selection);
            assert_eq!(scheme.selection.background.a, 1.0);
            assert_eq!(scheme.selection.foreground.a, 1.0);
            let palette_color = |slot| rgb_to_hsla(terminal.rgb(slot + offset));
            for slot in 0..8 {
                assert_eq!(scheme.palette_color(slot), palette_color(slot));
            }
            assert_eq!(
                [scheme.danger, scheme.success, scheme.warning, scheme.info],
                [1, 2, 3, 4].map(palette_color),
            );
            let syntax = crate::ui::syntax::SyntaxColors::from(&scheme);
            assert_eq!(syntax.color(TokenClass::Keyword), palette_color(5));
            assert_eq!(syntax.color(TokenClass::Type), palette_color(4));
            assert_eq!(syntax.color(TokenClass::Number), scheme.syntax_number);
            let markdown = crate::md::render::Palette::from_theme(&scheme);
            assert_eq!(markdown.search_match, palette_color(3).opacity(0.20));
            assert_eq!(markdown.active_search_match, palette_color(3).opacity(0.48));
        }
        let themes = std::slice::from_ref(&theme);
        for appearance in [
            WindowAppearance::Light,
            WindowAppearance::Dark,
            WindowAppearance::VibrantDark,
        ] {
            let resolve = |preference| {
                let settings = AppSettings {
                    theme: preference,
                    ..Default::default()
                };
                ThemeDefinition::resolve(themes, &settings, appearance)
            };
            assert_eq!(resolve(ThemePreference::Light), theme.light);
            assert_eq!(resolve(ThemePreference::Dark), theme.dark);
            assert_eq!(
                resolve(ThemePreference::System).is_dark,
                appearance != WindowAppearance::Light
            );
        }
    }

    #[test]
    fn built_in_literals_have_readable_contrast_without_changing_ansi() {
        let theme = Theme::light();
        let code_background = theme.background.blend(theme.fill_subtle);
        let syntax = crate::ui::syntax::SyntaxColors::from(&theme);
        for class in [TokenClass::String, TokenClass::Number, TokenClass::Literal] {
            let color = syntax.color(class);
            assert!(contrast_ratio(theme.background, color) >= 4.5);
            assert!(contrast_ratio(code_background, color) >= 4.5);
        }
        assert_eq!(
            rgb_to_hsla(TerminalColors::new(theme).rgb(3)),
            rgb(0xA66B20).into()
        );
        assert_eq!(
            rgb_to_hsla(TerminalColors::new(theme).rgb(2)),
            rgb(0x2F8F52).into()
        );
    }

    #[test]
    fn one_scheme_uses_the_built_in_palette_for_the_other() {
        let (light, dark) = EXAMPLE.split_once("[dark]").unwrap();
        let light_only = ThemeDefinition::parse(light).unwrap();
        let dark_only = ThemeDefinition::parse(&format!("name = 'Dark'\n[dark]{dark}")).unwrap();
        let example = ThemeDefinition::parse(EXAMPLE).unwrap();
        assert!(light_only.supports(false) && !light_only.supports(true));
        assert!(dark_only.supports(true) && !dark_only.supports(false));
        assert_eq!(light_only.light, example.light);
        assert_eq!(light_only.dark, Theme::dark());
        assert_eq!(dark_only.light, Theme::light());
        assert_eq!(dark_only.dark, example.dark);
    }

    #[test]
    fn incomplete_or_invalid_themes_are_rejected() {
        for source in [
            "name = 'Empty'".to_owned(),
            EXAMPLE.replacen("foreground = \"#242424\"\n", "", 1),
            EXAMPLE.replace("#2F81F7", "#GGGGGG"),
            EXAMPLE.replace("#2F81F7", "#2F81F780"),
            EXAMPLE.replace(", \"#FFFFFF\"", ""),
            EXAMPLE.replace("name = \"Example\"", "name = \" \""),
            EXAMPLE.replace("[dark]", "[dark]\ncanvas = \"#FFFFFF\""),
            EXAMPLE.replace("[light]", "[light]\nis_dark = true"),
        ] {
            assert!(ThemeDefinition::parse(&source).is_err(), "{source}");
        }
    }

    #[test]
    fn builtins_are_complete_and_choices_follow_the_active_appearance() {
        let themes = ThemeDefinition::bundled();
        assert_eq!(themes[0].name, "System");
        assert_eq!(themes[0].file, None);
        for theme in &themes {
            for dark in [false, true] {
                assert!(theme.supports(dark));
                let colors = theme.colors(dark);
                assert!(contrast_ratio(colors.background, colors.text) >= 4.5);
                assert!(
                    contrast_ratio(colors.selection.background, colors.selection.foreground) >= 4.5
                );
                assert!(contrast_ratio(colors.background, colors.accent) >= 3.0);
            }
        }
        let mut settings = AppSettings {
            light_theme: themes[1].file.clone(),
            dark_theme: themes[2].file.clone(),
            ..Default::default()
        };
        assert_eq!(
            ThemeDefinition::resolve(&themes, &settings, WindowAppearance::Light),
            themes[1].light
        );
        assert_eq!(
            ThemeDefinition::resolve(&themes, &settings, WindowAppearance::VibrantDark),
            themes[2].dark
        );
        settings.light_theme = Some("missing.toml".into());
        assert_eq!(
            ThemeDefinition::selected(&themes, &settings, false).name,
            "System"
        );
        assert_eq!(
            ThemeDefinition::selected(&themes, &settings, true).name,
            themes[2].name
        );
    }

    #[test]
    fn startup_catalog_only_loads_valid_toml_files() {
        let directory =
            std::env::temp_dir().join(format!("michelle-themes-{}", uuid::Uuid::new_v4()));
        let themes = ThemeDefinition::load_directory(&directory).unwrap();
        assert!(themes.is_empty());

        fs::write(directory.join("incomplete.toml"), "name = 'Incomplete'").unwrap();
        fs::write(directory.join("ignored.txt"), EXAMPLE).unwrap();
        fs::create_dir(directory.join("directory.toml")).unwrap();
        assert!(
            ThemeDefinition::load_directory(&directory)
                .unwrap()
                .is_empty()
        );

        fs::write(directory.join("custom.toml"), EXAMPLE).unwrap();
        fs::write(
            directory.join("alpha.toml"),
            EXAMPLE.replace("Example", "Alpha"),
        )
        .unwrap();
        let themes = ThemeDefinition::load_directory(&directory).unwrap();
        assert_eq!(themes.len(), 2);
        assert_eq!(themes[0].name, "Alpha");
        assert_eq!(themes[1].file.as_deref(), Some("custom.toml"));
        fs::remove_dir_all(directory).unwrap();
    }
}
