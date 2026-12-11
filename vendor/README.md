# Vendored Alacritty terminal

`alacritty_terminal` comes from version 0.26.0 on crates.io. The local patch
adds the current color override to `ColorRequest` while the parser handles the
query. A later palette change can no longer alter a queued reply. The vendored
package contains the library source and license. Michelle tests the patch in
`src/terminal.rs`.
