use super::*;
use crate::persistence::SidebarGesture;
use gpui::{Modifiers, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Panel {
    Left,
    Right,
}

/// Only a phased, precise scroll can start a swipe. Momentum has no start
/// phase, so clearing the active swipe also disarms the rest of the gesture.
#[derive(Default)]
pub(in crate::app) struct SidebarSwipe {
    active: Option<(Panel, Point<Pixels>)>,
}

impl SidebarSwipe {
    fn track(
        &mut self,
        event: &ScrollEvent,
        mode: SidebarGesture,
        window_width: Pixels,
    ) -> Option<(Panel, Pixels)> {
        let previous = self.active.take();
        let modifiers = match mode {
            SidebarGesture::Swipe => Modifiers::none(),
            SidebarGesture::OptionSwipe => Modifiers::alt(),
            SidebarGesture::Off => return None,
        };
        if event.source != ScrollSource::Pointer || event.modifiers != modifiers {
            return None;
        }
        let ScrollDelta::Pixels(delta) = event.delta else {
            return None;
        };
        let (panel, mut distance) = match event.touch_phase {
            TouchPhase::Started => {
                let panel = if event.position.x < window_width / 2.0 {
                    Panel::Left
                } else {
                    Panel::Right
                };
                (panel, Point::default())
            }
            TouchPhase::Moved => previous?,
            TouchPhase::Ended | TouchPhase::Cancelled => return None,
        };
        distance.x += delta.x;
        distance.y += delta.y.abs();
        // Reject vertical or diagonal scrolls early, even if they later turn.
        if distance.y >= px(8.0) && distance.x.abs() < distance.y * 2.0 {
            return None;
        }
        if distance.x.abs() >= px(64.0) {
            return Some((panel, distance.x));
        }
        self.active = Some((panel, distance));
        None
    }
}

impl Michelle {
    pub(in crate::app) fn sidebar_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Most events are vertical scrolls or momentum, already ruled out.
        if self.shell_ui.sidebar_swipe.active.is_none() && event.touch_phase != TouchPhase::Started
        {
            return;
        }
        if self.shell_ui.panel_resize_drag.is_some()
            || cx.has_active_drag()
            || crate::ui::menu::window_menu_activity(window, cx).get() > 0
        {
            self.shell_ui.sidebar_swipe = SidebarSwipe::default();
            return;
        }
        if let Some((panel, dx)) = self.shell_ui.sidebar_swipe.track(
            event,
            self.state.app_settings.sidebar_gesture,
            window.viewport_size().width,
        ) && let Some(swipe_right) = crate::platform::horizontal_swipe_is_right(dx)
        {
            match panel {
                Panel::Left => self.set_sidebar_visible(swipe_right, cx),
                Panel::Right => {
                    let visible = !swipe_right;
                    // Reopening an already visible panel would steal focus for its terminal.
                    if self.shell_ui.right_panel_visible != visible {
                        self.set_right_panel_visible(visible, cx);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SidebarGesture::{Off, OptionSwipe, Swipe};
    use TouchPhase::{Cancelled, Ended, Moved, Started};

    fn scroll(phase: TouchPhase, x: f32, y: f32) -> ScrollEvent {
        ScrollEvent {
            touch_phase: phase,
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            ..Default::default()
        }
    }

    const WIDTH: Pixels = px(1200.0);

    #[test]
    fn swipe_targets_the_half_where_it_started_even_after_crossing_the_center() {
        for (start_x, end_x, panel) in [
            (599., 800., Panel::Left),
            (600., 400., Panel::Right),
            (1199., 900., Panel::Right),
        ] {
            let mut swipe = SidebarSwipe::default();
            let mut start = scroll(Started, -20., 0.);
            start.position.x = px(start_x);
            let mut moved = scroll(Moved, -50., 0.);
            moved.position.x = px(end_x);
            assert_eq!(swipe.track(&start, Swipe, WIDTH), None);
            assert_eq!(swipe.track(&moved, Swipe, WIDTH), Some((panel, px(-70.))));
        }
    }

    #[test]
    fn one_swipe_commits_once_and_momentum_cannot_start_another() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(swipe.track(&scroll(Started, 18., 1.), Swipe, WIDTH), None);
        assert_eq!(
            swipe.track(&scroll(Moved, 50., 2.), Swipe, WIDTH),
            Some((Panel::Left, px(68.)))
        );
        assert_eq!(swipe.track(&scroll(Moved, -90., 0.), Swipe, WIDTH), None);
        assert_eq!(
            swipe.track(&scroll(Started, -74., 0.), Swipe, WIDTH),
            Some((Panel::Left, px(-74.)))
        );
        for phase in [Ended, Cancelled] {
            swipe.track(&scroll(Started, 30., 0.), Swipe, WIDTH);
            swipe.track(&scroll(phase, 0., 0.), Swipe, WIDTH);
            assert_eq!(swipe.track(&scroll(Moved, 80., 0.), Swipe, WIDTH), None);
        }
    }

    #[test]
    fn respects_modifiers_and_ignores_vertical_scroll_wheels_and_touchscreens() {
        let mut swipe = SidebarSwipe::default();
        let mut event = scroll(Started, 90., 0.);
        assert_eq!(swipe.track(&event, Off, WIDTH), None);
        assert_eq!(swipe.track(&event, OptionSwipe, WIDTH), None);
        event.modifiers = Modifiers::alt();
        assert_eq!(
            swipe.track(&event, OptionSwipe, WIDTH),
            Some((Panel::Left, px(90.)))
        );
        assert_eq!(swipe.track(&event, Swipe, WIDTH), None);
        event.modifiers.shift = true;
        assert_eq!(swipe.track(&event, OptionSwipe, WIDTH), None);

        for (x, y) in [(0., 18.), (80., -50.)] {
            assert_eq!(swipe.track(&scroll(Started, x, y), Swipe, WIDTH), None);
            assert_eq!(swipe.track(&scroll(Moved, 100., 0.), Swipe, WIDTH), None);
        }
        let mut event = scroll(Started, 90., 0.);
        event.source = ScrollSource::Touch;
        assert_eq!(swipe.track(&event, Swipe, WIDTH), None);
        event.source = ScrollSource::Pointer;
        event.delta = ScrollDelta::Lines(point(90., 0.));
        assert_eq!(swipe.track(&event, Swipe, WIDTH), None);
    }
}
