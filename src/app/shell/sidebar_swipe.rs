use super::*;
use crate::persistence::SidebarGesture;
use gpui::{Modifiers, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

/// Only a phased, precise scroll can start a swipe. Momentum has no start
/// phase, so dropping the distance also disarms the rest of the gesture.
#[derive(Default)]
pub(in crate::app) struct SidebarSwipe {
    distance: Option<Point<Pixels>>,
}

impl SidebarSwipe {
    fn track(
        &mut self,
        event: &ScrollEvent,
        mode: SidebarGesture,
        right_edge: Pixels,
    ) -> Option<Pixels> {
        let previous = self.distance.take();
        let modifiers = match mode {
            SidebarGesture::Swipe => Modifiers::none(),
            SidebarGesture::OptionSwipe => Modifiers::alt(),
            SidebarGesture::Off => return None,
        };
        if event.position.x >= right_edge
            || event.source != ScrollSource::Pointer
            || event.modifiers != modifiers
        {
            return None;
        }
        let ScrollDelta::Pixels(delta) = event.delta else {
            return None;
        };
        let mut distance = match event.touch_phase {
            TouchPhase::Started => Point::default(),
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
            return Some(distance.x);
        }
        self.distance = Some(distance);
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
        if self.shell_ui.sidebar_swipe.distance.is_none()
            && event.touch_phase != TouchPhase::Started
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
        let right_edge =
            window.viewport_size().width - px(self.shell_ui.right_panel_rendered_width);
        if let Some(dx) = self.shell_ui.sidebar_swipe.track(
            event,
            self.state.app_settings.sidebar_gesture,
            right_edge,
        ) && let Some(right) = crate::platform::horizontal_swipe_is_right(dx)
        {
            self.set_sidebar_visible(right, cx);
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

    const EDGE: Pixels = px(600.0);

    #[test]
    fn swipes_in_the_right_panel_cannot_toggle_the_sidebar() {
        let mut swipe = SidebarSwipe::default();
        let mut start = scroll(Started, 90., 0.);
        start.position.x = EDGE;
        assert_eq!(swipe.track(&start, Swipe, EDGE), None);
        assert_eq!(swipe.track(&scroll(Moved, 80., 0.), Swipe, EDGE), None);
        start.position.x = EDGE - px(1.0);
        assert_eq!(swipe.track(&start, Swipe, EDGE), Some(px(90.)));
    }

    #[test]
    fn one_swipe_commits_once_and_momentum_cannot_start_another() {
        let mut swipe = SidebarSwipe::default();
        assert_eq!(swipe.track(&scroll(Started, 18., 1.), Swipe, EDGE), None);
        assert_eq!(
            swipe.track(&scroll(Moved, 50., 2.), Swipe, EDGE),
            Some(px(68.))
        );
        assert_eq!(swipe.track(&scroll(Moved, -90., 0.), Swipe, EDGE), None);
        assert_eq!(
            swipe.track(&scroll(Started, -74., 0.), Swipe, EDGE),
            Some(px(-74.))
        );
        for phase in [Ended, Cancelled] {
            swipe.track(&scroll(Started, 30., 0.), Swipe, EDGE);
            swipe.track(&scroll(phase, 0., 0.), Swipe, EDGE);
            assert_eq!(swipe.track(&scroll(Moved, 80., 0.), Swipe, EDGE), None);
        }
    }

    #[test]
    fn respects_modifiers_and_ignores_vertical_scroll_wheels_and_touchscreens() {
        let mut swipe = SidebarSwipe::default();
        let mut event = scroll(Started, 90., 0.);
        assert_eq!(swipe.track(&event, Off, EDGE), None);
        assert_eq!(swipe.track(&event, OptionSwipe, EDGE), None);
        event.modifiers = Modifiers::alt();
        assert_eq!(swipe.track(&event, OptionSwipe, EDGE), Some(px(90.)));
        assert_eq!(swipe.track(&event, Swipe, EDGE), None);
        event.modifiers.shift = true;
        assert_eq!(swipe.track(&event, OptionSwipe, EDGE), None);

        for (x, y) in [(0., 18.), (80., -50.)] {
            assert_eq!(swipe.track(&scroll(Started, x, y), Swipe, EDGE), None);
            assert_eq!(swipe.track(&scroll(Moved, 100., 0.), Swipe, EDGE), None);
        }
        let mut event = scroll(Started, 90., 0.);
        event.source = ScrollSource::Touch;
        assert_eq!(swipe.track(&event, Swipe, EDGE), None);
        event.source = ScrollSource::Pointer;
        event.delta = ScrollDelta::Lines(point(90., 0.));
        assert_eq!(swipe.track(&event, Swipe, EDGE), None);
    }
}
