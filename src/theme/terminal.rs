use alacritty_terminal::vte::ansi::{NamedColor, Rgb};
use gpui::{Hsla, Rgba, rgb};

use super::{SelectionColors, Theme};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerminalPalette {
    pub foreground: Hsla,
    pub cursor: Hsla,
    pub cursor_text: Hsla,
    pub ansi: [Rgb; 16],
}

#[derive(Clone, Copy)]
pub(crate) struct TerminalColors {
    pub background: Hsla,
    pub selection: SelectionColors,
    pub palette: TerminalPalette,
}

impl TerminalColors {
    pub fn new(theme: Theme) -> Self {
        Self {
            background: theme.background,
            selection: theme.selection,
            palette: theme.terminal_palette,
        }
    }

    pub fn rgb(&self, index: usize) -> Rgb {
        match index {
            0..=15 => self.palette.ansi[index],
            16..=231 => {
                let index = index - 16;
                let channel = |value: usize| {
                    if value == 0 {
                        0
                    } else {
                        (55 + value * 40) as u8
                    }
                };
                Rgb {
                    r: channel(index / 36),
                    g: channel((index / 6) % 6),
                    b: channel(index % 6),
                }
            }
            232..=255 => {
                let value = 8 + (index - 232) as u8 * 10;
                Rgb {
                    r: value,
                    g: value,
                    b: value,
                }
            }
            index if index == NamedColor::Background as usize => hsla_to_rgb(self.background),
            index if index == NamedColor::Cursor as usize => hsla_to_rgb(self.palette.cursor),
            index
                if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                    .contains(&index) =>
            {
                let color = rgb_to_hsla(self.palette.ansi[index - NamedColor::DimBlack as usize]);
                hsla_to_rgb(color.blend(self.background.opacity(1.0 / 3.0)))
            }
            _ => hsla_to_rgb(self.palette.foreground),
        }
    }
}

pub(crate) fn rgb_to_hsla(color: Rgb) -> Hsla {
    rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}

pub(super) fn hsla_to_rgb(color: Hsla) -> Rgb {
    let Rgba { r, g, b, .. } = color.into();
    let byte = |channel: f32| (channel * 255.0).round() as u8;
    Rgb {
        r: byte(r),
        g: byte(g),
        b: byte(b),
    }
}
