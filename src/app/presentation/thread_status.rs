use crate::model::SessionStatus;
use crate::ui::{Tooltip, icon, motion};
use gpui::{
    App, Context, Div, Entity, Hsla, Render, RenderOnce, Stateful, Window, div, prelude::*, px,
};

#[derive(Debug, PartialEq)]
enum Indicator {
    Working,
    Unseen,
    Icon(&'static str),
}

fn indicator(status: SessionStatus, unseen: bool) -> Option<Indicator> {
    match status {
        SessionStatus::Connecting | SessionStatus::Working => Some(Indicator::Working),
        _ if unseen => Some(Indicator::Unseen),
        SessionStatus::Waiting => Some(Indicator::Icon("exclamationmark.circle")),
        SessionStatus::Background => Some(Indicator::Icon("hourglass")),
        SessionStatus::Failed => Some(Indicator::Icon("xmark")),
        SessionStatus::Idle => None,
    }
}

pub(in crate::app) fn thread_status(
    status: SessionStatus,
    unseen: bool,
    color: Hsla,
    unseen_color: Hsla,
) -> Option<Stateful<Div>> {
    let indicator = indicator(status, unseen)?;
    let slot = div()
        .id("thread-status")
        .flex()
        .flex_none()
        .items_center()
        .justify_center();
    Some(match indicator {
        Indicator::Working => slot.text_color(color).child(ThreadSpinner),
        Indicator::Unseen => slot
            .tooltip(Tooltip::text(tr!("sidebar.status_unseen")))
            .child(div().size(px(8.0)).rounded_full().bg(unseen_color)),
        Indicator::Icon(name) => slot.child(icon(name, 12.0, color)),
    })
}

// Give the pulse clock its own view. Notifying the palette's root on each
// tick would invalidate the cached transcript and both side panes.
#[derive(IntoElement)]
struct ThreadSpinner;

impl RenderOnce for ThreadSpinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        window.with_global_id("thread-spinner".into(), |id, window| {
            window.with_element_state(id, |view: Option<Entity<Self>>, _| {
                let view = view.unwrap_or_else(|| cx.new(|_| self));
                (view.clone(), view)
            })
        })
    }
}

impl Render for ThreadSpinner {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        motion::spinner_slow(13.0, window.text_style().color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_indicators_follow_sidebar_priority() {
        use SessionStatus::*;
        assert_eq!(indicator(Idle, false), None);
        for status in [Connecting, Working] {
            for unseen in [false, true] {
                assert_eq!(indicator(status, unseen), Some(Indicator::Working));
            }
        }
        for status in [Idle, Waiting, Background, Failed] {
            assert_eq!(indicator(status, true), Some(Indicator::Unseen));
        }
        for (status, icon) in [
            (Waiting, "exclamationmark.circle"),
            (Background, "hourglass"),
            (Failed, "xmark"),
        ] {
            assert_eq!(indicator(status, false), Some(Indicator::Icon(icon)));
        }
    }
}
