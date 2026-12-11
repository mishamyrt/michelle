# Vendored Alacritty terminal

`alacritty_terminal` comes from version 0.26.0 on crates.io. The local patch
adds the current color override to `ColorRequest` while the parser handles the
query. A later palette change can no longer alter a queued reply. The vendored
package contains the library source and license. Michelle tests the patch in
`src/terminal.rs`.

# Vendored GPUI Apple renderer

`gpui_platform_apple` is the Apache-2.0 crates.io release 0.3.0. The patch in
`src/metal_renderer.rs` adds destination-out blending for a gradient quad
on a transparent surface. Its unused border saturation carries the blend flag
through GPUI scene caching. Keep this quad below overlays and scrollbars.
The build script locates GPUI through Michelle's lockfile for the target.
Run `cargo test --locked -p michelle --lib metal_mask_fades` on a Metal device
after updating the renderer.
