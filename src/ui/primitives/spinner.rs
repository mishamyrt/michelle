use std::{fmt::Write, time::Duration};

use gpui::{AnyElement, Hsla, prelude::*, px, svg};

use super::motion::{Pulse, pulse};

const FRAMES: [&str; 8] = [
    "spinner/0",
    "spinner/1",
    "spinner/2",
    "spinner/3",
    "spinner/4",
    "spinner/5",
    "spinner/6",
    "spinner/7",
];
const PERIOD: Duration = Duration::from_millis(900);

/// A system-style progress indicator: fixed rounded spokes with a clockwise
/// fading trail. The shared pulse clock also honors reduce motion.
pub fn spinner(size: f32, color: Hsla) -> AnyElement {
    spinner_pulse(size, color).into_any_element()
}

/// Half-rate progress indicator for panes that stay busy for a whole turn.
pub fn spinner_slow(size: f32, color: Hsla) -> AnyElement {
    spinner_pulse(size, color).every(2).into_any_element()
}

fn spinner_pulse(size: f32, color: Hsla) -> Pulse {
    pulse(PERIOD, move |phase| {
        let head = (phase * FRAMES.len() as f32) as usize % FRAMES.len();
        // SVG masks antialias the straight edges of the spokes and are cached per size.
        svg()
            .path(FRAMES[head])
            .size(px(size))
            .text_color(color)
            .flex_none()
            .into_any_element()
    })
}

pub(crate) fn spinner_svg(path: &str) -> Option<Vec<u8>> {
    let head = FRAMES.iter().position(|&frame| path == frame)?;
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 100 100"><g stroke="white" stroke-width="12" stroke-linecap="round">"#,
    );
    for index in 0..FRAMES.len() {
        let age = (head + FRAMES.len() - index) % FRAMES.len();
        let opacity = 1.0 - 0.88 * age as f32 / (FRAMES.len() - 1) as f32;
        let _ = write!(
            svg,
            r#"<line x1="50" y1="6.5" x2="50" y2="24" transform="rotate({} 50 50)" opacity="{opacity}"/>"#,
            index * 45,
        );
    }
    svg.push_str("</g></svg>");
    Some(svg.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn spinner_frames_rasterize_with_antialiased_edges() {
        let renderer = gpui::SvgRenderer::new(Arc::new(crate::assets::Assets::default()));
        for frame in FRAMES {
            let svg = spinner_svg(frame).unwrap();
            let image = renderer.render_single_frame(&svg, 0.12).unwrap();
            let pixels = image.as_bytes(0).unwrap();
            assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] == 0));
            assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] > 220));
            assert!(
                pixels
                    .chunks_exact(4)
                    .any(|pixel| (1..=16).contains(&pixel[3]))
            );
        }
    }
}
