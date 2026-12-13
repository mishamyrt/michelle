# Themes

In **Settings → Appearance**, choose a theme for **Light Mode** and another for
**Dark Mode**. Both start with [System](../assets/themes/michelle.toml), the
original Michelle palette. **Color Scheme** controls which mode is active.
Choose **System** to follow macOS, or **Light** or **Dark** to keep one mode active.

In **Appearance**, click **Import** under **Import Theme** and choose a Michelle
theme bundle (TOML) or a Ghostty theme, including a file without an extension.
Select the preview under **Custom** to apply it. To create a Michelle theme,
edit the name and colors in a copy of the [example TOML](themes/example.toml).

Michelle saves a copy in `~/Library/Application Support/Michelle/themes/`.
If the filename is taken, Michelle reuses an identical copy or adds a number
to the new filename. Restart Michelle to pick up manual edits in this folder.
The filename identifies the theme in settings, so changing its display name
preserves the selection.

To remove a theme, right-click its preview under **Custom** or press
**Shift-F10** on the focused card. Choose **Delete theme** and confirm.
Michelle deletes its copy and restores **System** in each mode using the theme.

Michelle converts each Ghostty theme to a single TOML palette named after
the file. A background with OKLCH lightness of 0.59 or higher places it in
**Light Mode**. Lower values place it in **Dark Mode**. The importer uses the
six base colors below and reads `palette = index=color` for indices 0–15.

A Michelle TOML file can include `[light]`, `[dark]`, or both. Each theme appears only
in the rows for the schemes it supplies. Every supplied palette needs these fields.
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
roles from the palette.

Michelle skips invalid files and logs their errors. If the selected file is missing or invalid,
Michelle uses System for the affected mode.
