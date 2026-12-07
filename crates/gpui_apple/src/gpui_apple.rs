#![cfg(any(target_os = "macos", target_os = "ios"))]
//! Shared Apple rendering and task dispatch for GPUI.
//!
//! This crate renders GPUI scenes directly with Metal on Apple platforms. It
//! owns GPU resources and shaders while leaving application lifecycle,
//! windowing, and input to each platform backend.

mod dispatcher;
mod metal_atlas;
pub mod metal_renderer;

#[cfg(target_os = "macos")]
pub mod theme_transition;

pub use dispatcher::{AppleActivity, AppleDispatcher};
