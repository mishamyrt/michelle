use gpui::{Hsla, hsla, rgb};

/// Color families shared by themes. These tokens have no application or
/// component roles; a theme decides where each color is used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub labels: LabelColors,
    pub fills: FillColors,
    pub separators: SeparatorColors,
    pub colors: SystemColors,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelColors {
    pub primary: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub quaternary: Hsla,
}

/// Translucent neutral layers, ordered from strongest to weakest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FillColors {
    pub primary: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub quaternary: Hsla,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeparatorColors {
    pub standard: Hsla,
    pub strong: Hsla,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SystemColors {
    pub blue: Hsla,
    pub blue_deep: Hsla,
    pub green: Hsla,
    pub green_bright: Hsla,
    pub orange: Hsla,
    pub yellow: Hsla,
    pub red: Hsla,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            labels: LabelColors {
                primary: rgb(0xE2E2E2).into(),
                secondary: rgb(0xA3A3A3).into(),
                tertiary: rgb(0x7D7D7D).into(),
                quaternary: rgb(0x575757).into(),
            },
            fills: FillColors {
                primary: hsla(220.0 / 360.0, 0.10, 0.90, 0.09),
                secondary: hsla(220.0 / 360.0, 0.10, 0.90, 0.08),
                tertiary: hsla(0.0, 0.0, 0.941, 0.06),
                quaternary: hsla(220.0 / 360.0, 0.10, 0.90, 0.05),
            },
            separators: SeparatorColors {
                standard: hsla(220.0 / 360.0, 0.10, 0.90, 0.07),
                strong: hsla(220.0 / 360.0, 0.10, 0.90, 0.11),
            },
            colors: SystemColors {
                blue: rgb(0x0A99FF).into(),
                blue_deep: rgb(0x3B79FF).into(),
                green: rgb(0x62C987).into(),
                green_bright: rgb(0x82E087).into(),
                orange: rgb(0xE0B36A).into(),
                yellow: rgb(0xEAB308).into(),
                red: rgb(0xE2726A).into(),
            },
        }
    }

    pub fn light() -> Self {
        Self {
            labels: LabelColors {
                primary: hsla(0.0, 0.0, 0.0, 0.85),
                secondary: hsla(0.0, 0.0, 0.0, 0.5),
                tertiary: hsla(0.0, 0.0, 0.0, 0.25),
                quaternary: hsla(0.0, 0.0, 0.0, 0.10),
            },
            fills: FillColors {
                primary: hsla(220.0 / 360.0, 0.10, 0.12, 0.09),
                secondary: hsla(220.0 / 360.0, 0.10, 0.12, 0.07),
                tertiary: hsla(0.0, 0.0, 0.078, 0.06),
                quaternary: hsla(220.0 / 360.0, 0.10, 0.12, 0.05),
            },
            separators: SeparatorColors {
                standard: hsla(0.0, 0.0, 0.0, 0.08),
                strong: hsla(220.0 / 360.0, 0.10, 0.12, 0.14),
            },
            colors: SystemColors {
                blue: rgb(0x0088FF).into(),
                blue_deep: rgb(0x2563EB).into(),
                green: rgb(0x2F8F52).into(),
                green_bright: rgb(0x289A2E).into(),
                orange: rgb(0xA66B20).into(),
                yellow: rgb(0xCA8A04).into(),
                red: rgb(0xC64A42).into(),
            },
        }
    }
}
