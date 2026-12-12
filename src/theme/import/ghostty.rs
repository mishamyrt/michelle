//! Convert a single Ghostty palette to the TOML read by the theme catalog.
use crate::theme::oklch;
use anyhow::{Context as _, Result, ensure};
use gpui::Rgba;
use toml::{Table, Value};

fn scheme(lightness: f32) -> &'static str {
    if lightness >= 0.59 { "light" } else { "dark" }
}

fn color(value: &str) -> Result<String> {
    let value = value.trim().trim_matches('"');
    let hex = value.strip_prefix('#').unwrap_or(value);
    ensure!(
        hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid RGB color"
    );
    Ok(format!("#{hex}"))
}

pub(super) fn to_toml(name: &str, source: &str) -> Result<String> {
    let mut palette = Table::new();
    let mut ansi: [Option<Value>; 16] = Default::default();
    for line in source.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').context("expected a Ghostty setting")?;
        match key.trim() {
            "palette" => {
                let (index, rgb) = value.split_once('=').context("missing palette index")?;
                let index = index.trim().parse::<u8>()?;
                if let Some(slot) = ansi.get_mut(usize::from(index)) {
                    *slot = Some(Value::String(color(rgb)?));
                }
            }
            key @ ("background"
            | "foreground"
            | "cursor-color"
            | "cursor-text"
            | "selection-background"
            | "selection-foreground") => {
                palette.insert(key.to_owned(), Value::String(color(value)?));
            }
            // Only import theme colors, even when given a full Ghostty config.
            _ => {}
        }
    }

    let background = palette
        .get("background")
        .and_then(Value::as_str)
        .context("missing background")?;
    let lightness = oklch::from_srgb(Rgba::try_from(background)?).l;
    let ansi = ansi
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .context("missing ANSI color")?;
    palette.insert("ansi".into(), Value::Array(ansi));
    let mut theme = Table::new();
    theme.insert("name".into(), Value::String(name.to_owned()));
    theme.insert(scheme(lightness).into(), Value::Table(palette));
    Ok(toml::to_string(&theme)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lightness_threshold_is_inclusive() {
        assert_eq!(scheme(0.59), "light");
        assert_eq!(scheme(0.58999), "dark");
    }
}
