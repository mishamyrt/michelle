# Themes

Michelle includes a [built-in theme](../assets/themes/michelle.toml).
**Color Scheme** chooses System, Light, or Dark. System follows macOS appearance.

Copy the [example TOML](themes/example.toml) into
`~/Library/Application Support/Michelle/themes/`, edit its `name` and colors,
and restart Michelle. Select it under **Settings → Appearance → Theme**.
Michelle loads themes once at startup. The filename identifies the theme in
settings, so changing its display name preserves the selection.

A file can include `[light]`, `[dark]`, or both. Michelle uses its built-in
palette for a missing scheme. Every supplied palette needs these fields.
Use opaque hex colors such as `"#0D1117"`.

| Field | Role |
| --- | --- |
| `background` | Terminal background and base for app surfaces |
| `foreground` | Terminal and UI text, plus the base for secondary text and borders |
| `cursor-color` | Terminal cursor and UI accent |
| `cursor-text` | Text under the terminal cursor |
| `selection-background` | Background for selected text in the app and terminal |
| `selection-foreground` | Foreground for selected text in the app and terminal |
| `ansi` | Exactly 16 entries in ANSI order, indices 0–7 followed by 8–15 |

Highlighted menu and picker rows use white text. Michelle darkens the accent
in OKLCH only when needed for 4.5:1 contrast, preserving its hue and reducing
chroma only to stay within sRGB. The terminal cursor keeps its original color.

Each ANSI group uses this order: black, red, green, yellow, blue, magenta,
cyan, white. Michelle derives status colors, syntax highlighting, and other UI
roles from the palette. Copy the colors from a Ghostty theme into this TOML
format and place each `palette = index=color` entry at the matching `ansi` index.

Michelle skips invalid files and logs their errors. If the selected file is missing or invalid,
Michelle uses the built-in theme with the selected color scheme.
