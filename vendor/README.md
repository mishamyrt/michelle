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

The macOS patch in `src/display_link/pacing.rs` registers each view's
`CADisplayLink` on a shared timing thread. On macOS 27 with a 60 Hz primary
monitor, AppKit can limit callbacks on its main run loop to 60 Hz even on
the 120 Hz built-in display. The timing thread coalesces ticks and schedules
delivery in the main run loop's common modes. This keeps frames moving while
a native menu holds the main dispatch queue. GPUI still pauses each link
independently. Run `cargo test --locked -p michelle --test appkit` to check
menu tracking and link lifetime on each connected display. When updating GPUI,
check both displays with the FPS counter enabled and verify that rendering
settles when it is off.
