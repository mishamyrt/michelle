use std::ops::Range;

use gpui::{
    App, ClipboardEntry, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    Pixels, Render, SharedString, Subscription, Window, div, prelude::*,
};

use crate::ui::text_field::{InputEvent, MediaPaste, SubmitSteer, TextInput};

#[cfg(test)]
mod tests;

const LARGE_TEXT_PASTE_CHARS: usize = 4_000;

/// What the composer tells its owner. `Submit` and `SubmitSteer` carry the
/// trimmed prompt; the remaining events report composer-level interactions
/// or mirror [`InputEvent`] from the embedded field.
#[derive(Clone)]
pub enum ComposerEvent {
    /// Enter: send the prompt, or queue it behind the running turn.
    Submit(String),
    /// Primary modifier + Enter: deliver the prompt into the running turn
    /// instead of queueing it behind the turn.
    SubmitSteer(String),
    /// Primary modifier + Enter in an empty composer: activate the oldest
    /// queued follow-up's Steer control.
    SteerQueued,
    Focus,
    Edited,
    /// Backspace in an already-empty composer — the chat idiom for "remove
    /// the last staged attachment".
    BackspaceOnEmpty,
}

/// An image, file, or large text paste, re-emitted from the embedded field's
/// [`MediaPaste`]. The owning view persists the entries and presents them as
/// attachment chips.
#[derive(Clone)]
pub struct ComposerAttachmentPaste(pub Vec<ClipboardEntry>);

/// The prompt composer, built on [`TextInput`]: a self-sizing multi-line
/// field where Enter submits the trimmed prompt and clears, the primary
/// modifier + Enter steers it into the running turn instead, and image or
/// file pastes surface as attachments rather than text. Everything textual —
/// editing, IME, undo, selection — is the embedded field's; this component
/// owns only the prompt policy on top.
pub struct ComposerInput {
    input: Entity<TextInput>,
    pending_attachment_pastes: usize,
    /// Clone of the embedded field's handle, so `focus()` needs no `cx`.
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ComposerInput {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line()
                .submit_on_enter()
                .auto_height()
                .media_paste()
                .placeholder(tr!("input.do_anything"))
        });
        let focus_handle = input.read(cx).focus();
        let _subscriptions = vec![
            cx.subscribe(&input, |composer, _, event: &InputEvent, cx| match event {
                InputEvent::Submit(raw) => {
                    if composer.has_pending_attachment_pastes() {
                        return;
                    }
                    // The prompt is consumed by sending it, and whitespace
                    // alone is nothing to send.
                    let value = raw.trim().to_owned();
                    if !value.is_empty() {
                        composer.input.update(cx, |input, cx| input.clear(cx));
                        cx.emit(ComposerEvent::Submit(value));
                    }
                }
                InputEvent::Focus => cx.emit(ComposerEvent::Focus),
                InputEvent::Edited => cx.emit(ComposerEvent::Edited),
                InputEvent::BackspaceOnEmpty => cx.emit(ComposerEvent::BackspaceOnEmpty),
            }),
            cx.subscribe(&input, |_, _, event: &MediaPaste, cx| {
                cx.emit(ComposerAttachmentPaste(event.0.clone()));
            }),
        ];
        Self {
            input,
            pending_attachment_pastes: 0,
            focus_handle,
            _subscriptions,
        }
    }

    /// Opt the main composer into text-file pastes; inline message editors
    /// keep ordinary text pasting because they do not stage attachments.
    pub fn attach_large_text_pastes(self, cx: &mut Context<Self>) -> Self {
        self.input.update(cx, |input, _| {
            input.attach_text_pastes_at(LARGE_TEXT_PASTE_CHARS)
        });
        self
    }

    pub fn has_pending_attachment_pastes(&self) -> bool {
        self.pending_attachment_pastes > 0
    }

    pub fn begin_attachment_paste(&mut self, cx: &mut Context<Self>) {
        self.pending_attachment_pastes += 1;
        cx.notify();
    }

    pub fn finish_attachment_paste(&mut self, cx: &mut Context<Self>) {
        self.pending_attachment_pastes = self.pending_attachment_pastes.saturating_sub(1);
        cx.notify();
    }

    /// Forwarded [`TextInput::set_padding_x`], for the embedded field the
    /// constructor already created.
    pub fn padding_x(self, padding: Pixels, cx: &mut Context<Self>) -> Self {
        self.input
            .update(cx, |input, _| input.set_padding_x(padding));
        self
    }

    pub fn focus(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn content<'a>(&self, cx: &'a App) -> &'a str {
        self.input.read(cx).content()
    }

    /// Caret byte offset, for the autocomplete's trigger detection.
    pub fn cursor(&self, cx: &App) -> usize {
        self.input.read(cx).cursor()
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.clear(cx));
    }

    pub fn set_content(&mut self, content: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_content(content, cx));
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
    }

    /// Splice `text` over `range`, as the `@`/`/` autocomplete accepts a row.
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.replace_range(range, text, cx));
    }

    pub fn preserve_visual_focus_for_context_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.input.update(cx, |input, cx| {
            input.preserve_visual_focus_for_context_menu(window, cx)
        })
    }

    pub fn release_visual_focus_for_context_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |input, cx| {
            input.release_visual_focus_for_context_menu(window, cx)
        });
    }
}

impl Render for ComposerInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            // The embedded field propagates SubmitSteer; this ancestor
            // handler is where steering becomes a composer event.
            .on_action(cx.listener(|composer, _: &SubmitSteer, _, cx| {
                if composer.has_pending_attachment_pastes() {
                    return;
                }
                let value = composer.content(cx).trim().to_owned();
                if value.is_empty() {
                    cx.emit(ComposerEvent::SteerQueued);
                    return;
                }
                composer.input.update(cx, |input, cx| input.clear(cx));
                cx.emit(ComposerEvent::SubmitSteer(value));
            }))
            .child(self.input.clone())
    }
}

impl Focusable for ComposerInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<ComposerEvent> for ComposerInput {}
impl EventEmitter<ComposerAttachmentPaste> for ComposerInput {}
