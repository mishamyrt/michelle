use std::{cell::RefCell, rc::Rc};

use gpui::{
    ClipboardEntry, ClipboardItem, Context, Entity, Render, TestAppContext, Window, div,
    prelude::*, px,
};

use super::{ComposerAttachmentPaste, ComposerEvent, ComposerInput, LARGE_TEXT_PASTE_CHARS};

struct ComposerHarness {
    composer: Entity<ComposerInput>,
}

impl Render for ComposerHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(300.))
            .text_size(px(13.5))
            .line_height(px(22.0))
            .child(self.composer.clone())
    }
}

fn setup_composer<'a>(
    cx: &'a mut TestAppContext,
) -> (Entity<ComposerInput>, &'a mut gpui::VisualTestContext) {
    cx.update(crate::ui::text_field::init_keys);
    let (harness, cx) = cx.add_window_view(|window, cx| {
        let composer = cx.new(|cx| ComposerInput::new(window, cx).attach_large_text_pastes(cx));
        ComposerHarness { composer }
    });
    let composer = cx.read_entity(&harness, |harness, _| harness.composer.clone());
    cx.update(|window, cx| window.focus(&composer.read(cx).focus(), cx));
    cx.run_until_parked();
    (composer, cx)
}

#[gpui::test]
fn large_text_paste_emits_an_attachment_without_replacing_the_draft(cx: &mut TestAppContext) {
    let (composer, cx) = setup_composer(cx);
    let pasted = format!(
        "  начало\r\n{}\rконец  ",
        "🙂".repeat(LARGE_TEXT_PASTE_CHARS)
    );
    let events: Rc<RefCell<Vec<ComposerAttachmentPaste>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerAttachmentPaste, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
        composer.update(cx, |composer, cx| composer.set_content("Inspect this", cx));
        cx.write_to_clipboard(ClipboardItem::new_string(pasted.clone()));
    });
    cx.simulate_keystrokes("secondary-v");
    assert!(matches!(
        events.borrow().as_slice(),
        [ComposerAttachmentPaste(entries)]
            if matches!(entries.as_slice(), [ClipboardEntry::String(text)] if text.text() == &pasted)
    ));
    cx.read_entity(&composer, |composer, cx| {
        assert_eq!(composer.content(cx), "Inspect this")
    });
}

#[gpui::test]
fn text_paste_threshold_counts_characters_and_keeps_short_pastes_inline(cx: &mut TestAppContext) {
    let (composer, cx) = setup_composer(cx);
    let short = "🙂".repeat(LARGE_TEXT_PASTE_CHARS - 1);
    let events: Rc<RefCell<Vec<ComposerAttachmentPaste>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerAttachmentPaste, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
        cx.write_to_clipboard(ClipboardItem::new_string(short.clone()));
    });
    cx.simulate_keystrokes("secondary-v");
    assert!(events.borrow().is_empty());
    cx.read_entity(&composer, |composer, cx| {
        assert_eq!(composer.content(cx), short)
    });
    let long = format!("{short}🙂");
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(long)));
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(events.borrow().len(), 1);
    cx.read_entity(&composer, |composer, cx| {
        assert_eq!(composer.content(cx), short)
    });
}

#[gpui::test]
fn pending_attachment_pastes_block_submission_until_every_upload_finishes(cx: &mut TestAppContext) {
    let (composer, cx) = setup_composer(cx);
    let events: Rc<RefCell<Vec<ComposerEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
        composer.update(cx, |composer, cx| {
            composer.set_content("Inspect this", cx);
            composer.begin_attachment_paste(cx);
            composer.begin_attachment_paste(cx);
        });
    });
    events.borrow_mut().clear();
    cx.simulate_keystrokes("enter secondary-enter");
    assert!(events.borrow().is_empty());
    composer.update(cx, |composer, cx| composer.finish_attachment_paste(cx));
    cx.simulate_keystrokes("enter");
    assert!(events.borrow().is_empty());
    cx.read_entity(&composer, |composer, cx| {
        assert_eq!(composer.content(cx), "Inspect this")
    });
    composer.update(cx, |composer, cx| composer.finish_attachment_paste(cx));
    cx.simulate_keystrokes("enter");
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ComposerEvent::Submit(text) if text == "Inspect this"))
    );
    cx.read_entity(&composer, |composer, cx| {
        assert_eq!(composer.content(cx), "")
    });
}

#[gpui::test]
fn secondary_enter_steers_text_or_activates_the_queue(cx: &mut TestAppContext) {
    let (composer, cx) = setup_composer(cx);
    let events: Rc<RefCell<Vec<ComposerEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&composer, move |_, event: &ComposerEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });

    cx.simulate_keystrokes("secondary-enter");
    assert!(matches!(
        events.borrow().last(),
        Some(ComposerEvent::SteerQueued)
    ));

    composer.update(cx, |composer, cx| composer.set_content("hold on", cx));
    events.borrow_mut().clear();
    cx.simulate_keystrokes("secondary-enter");
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ComposerEvent::SubmitSteer(text) if text == "hold on"))
    );
    cx.read_entity(&composer, |composer, cx| {
        assert_eq!(composer.content(cx), "")
    });
}
