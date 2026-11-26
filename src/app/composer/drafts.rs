use super::*;

const COMPOSER_DRAFT_SAVE_DELAY: Duration = Duration::from_millis(250);

pub(in crate::app) struct ComposerDraftState {
    drafts: ComposerDrafts,
    draft_store: ComposerDraftStore,
    draft_save_generation: u64,
    attachments: Vec<ComposerAttachment>,
    review_reply: Option<crate::model::ReviewReply>,
}

#[derive(Clone, Debug)]
pub(in crate::app) struct ComposerAttachment {
    /// Materialized path on the daemon host. This is the only path sent to a
    /// provider or persisted with a task.
    pub(in crate::app) path: PathBuf,
    /// Ephemeral decoded client image used only for an immediate preview after
    /// upload. It is never persisted or sent to the daemon.
    pub(in crate::app) client_preview_image: Option<Arc<image_preview::model::CachedImage>>,
    /// What the submission sends: relative to the project root when the file
    /// is inside it, absolute otherwise, directories with a trailing slash.
    pub(in crate::app) mention: String,
    /// Basename drawn on the chip.
    pub(in crate::app) name: SharedString,
    pub(in crate::app) is_dir: bool,
    /// Whether the chip shows a thumbnail. Decided by extension at drop time
    /// so render never touches the filesystem.
    pub(in crate::app) is_image: bool,
    /// Daemon-issued durable reference retained by task persistence.
    pub(in crate::app) blob_reference: Option<String>,
}

impl ComposerDraftState {
    pub(in crate::app) fn new(
        draft_store: ComposerDraftStore,
        drafts: ComposerDrafts,
        attachments: Vec<ComposerAttachment>,
        review_reply: Option<crate::model::ReviewReply>,
    ) -> Self {
        Self {
            drafts,
            draft_store,
            draft_save_generation: 0,
            attachments,
            review_reply,
        }
    }

    pub(super) fn stage_attachment(&mut self, attachment: ComposerAttachment) -> bool {
        if self.attachments.iter().any(|staged| {
            staged.path == attachment.path
                || attachment
                    .blob_reference
                    .as_ref()
                    .is_some_and(|reference| staged.blob_reference.as_ref() == Some(reference))
        }) {
            return false;
        }
        self.attachments.push(attachment);
        true
    }

    pub(super) fn attachment_chips(&self) -> impl Iterator<Item = (usize, &ComposerAttachment)> {
        self.attachments.iter().enumerate()
    }

    pub(super) fn has_attachments(&self) -> bool {
        !self.attachments.is_empty()
    }

    pub(super) fn remove_attachment(&mut self, index: usize) -> bool {
        if index >= self.attachments.len() {
            return false;
        }
        self.attachments.remove(index);
        true
    }

    pub(super) fn undo_last_attachment(&mut self) -> bool {
        self.attachments.pop().is_some()
    }

    pub(super) fn take_attachments_for_submission(&mut self) -> Vec<MessageAttachment> {
        self.attachments
            .drain(..)
            .map(MessageAttachment::from)
            .collect()
    }

    pub(in crate::app) fn set_review_context(&mut self, reply: Option<crate::model::ReviewReply>) {
        self.review_reply = reply;
    }

    pub(super) fn review_context(&self) -> Option<&crate::model::ReviewReply> {
        self.review_reply.as_ref()
    }

    pub(super) fn take_review_context(&mut self) -> Option<crate::model::ReviewReply> {
        self.review_reply.take()
    }

    pub(super) fn restore_submission_presentation(
        &mut self,
        attachments: Vec<MessageAttachment>,
        review_reply: Option<crate::model::ReviewReply>,
    ) {
        self.attachments = attachments
            .into_iter()
            .map(ComposerAttachment::from)
            .collect();
        self.review_reply = review_reply;
    }

    fn capture(&mut self, key: crate::persistence::ComposerDraftKey, text: String) -> bool {
        self.drafts.set(
            key,
            crate::persistence::ComposerDraft {
                text,
                attachments: self
                    .attachments
                    .iter()
                    .map(crate::persistence::ComposerDraftAttachment::from)
                    .collect(),
                review_reply: self.review_reply.clone(),
            },
        )
    }

    fn move_plain_draft(
        &mut self,
        source: crate::persistence::ComposerDraftKey,
        destination: crate::persistence::ComposerDraftKey,
    ) -> bool {
        if self
            .drafts
            .get(source)
            .is_some_and(|draft| draft.review_reply.is_some())
        {
            return false;
        }
        self.drafts.move_to_empty(source, destination)
    }

    fn restore(&mut self, key: Option<crate::persistence::ComposerDraftKey>) -> String {
        let draft = key
            .and_then(|key| self.drafts.get(key))
            .cloned()
            .unwrap_or_default();
        self.attachments = draft
            .attachments
            .into_iter()
            .map(ComposerAttachment::from)
            .collect();
        self.review_reply = draft.review_reply;
        draft.text
    }

    fn remove(&mut self, key: crate::persistence::ComposerDraftKey) -> bool {
        self.drafts.remove(key)
    }

    pub(super) fn amend_saved_draft(
        &mut self,
        key: crate::persistence::ComposerDraftKey,
        edit: impl FnOnce(&mut crate::persistence::ComposerDraft),
    ) {
        let mut draft = self.drafts.get(key).cloned().unwrap_or_default();
        edit(&mut draft);
        self.drafts.set(key, draft);
    }

    fn next_save_generation(&mut self) -> u64 {
        self.draft_save_generation = self.draft_save_generation.saturating_add(1);
        self.draft_save_generation
    }

    fn save_snapshot(
        &self,
        generation: u64,
    ) -> impl FnOnce() -> std::io::Result<()> + Send + 'static + use<> {
        let store = self.draft_store.clone();
        let drafts = self.drafts.clone();
        move || store.save(drafts, generation)
    }
}

impl From<&ComposerAttachment> for crate::persistence::ComposerDraftAttachment {
    fn from(attachment: &ComposerAttachment) -> Self {
        Self {
            path: attachment.path.clone(),
            mention: attachment.mention.clone(),
            name: attachment.name.to_string(),
            is_dir: attachment.is_dir,
            is_image: attachment.is_image,
            blob_reference: attachment.blob_reference.clone(),
        }
    }
}

impl From<crate::persistence::ComposerDraftAttachment> for ComposerAttachment {
    fn from(attachment: crate::persistence::ComposerDraftAttachment) -> Self {
        Self {
            path: attachment.path,
            client_preview_image: None,
            mention: attachment.mention,
            name: SharedString::from(attachment.name),
            is_dir: attachment.is_dir,
            is_image: attachment.is_image,
            blob_reference: attachment.blob_reference,
        }
    }
}

impl From<ComposerAttachment> for MessageAttachment {
    fn from(attachment: ComposerAttachment) -> Self {
        Self {
            path: attachment.path,
            mention: attachment.mention,
            name: attachment.name.to_string(),
            is_dir: attachment.is_dir,
            is_image: attachment.is_image,
            blob_reference: attachment.blob_reference,
        }
    }
}

impl From<MessageAttachment> for ComposerAttachment {
    fn from(attachment: MessageAttachment) -> Self {
        Self {
            path: attachment.path,
            client_preview_image: None,
            mention: attachment.mention,
            name: SharedString::from(attachment.name),
            is_dir: attachment.is_dir,
            is_image: attachment.is_image,
            blob_reference: attachment.blob_reference,
        }
    }
}

impl Michelle {
    pub(in crate::app) fn selected_composer_draft_key(
        &self,
    ) -> Option<crate::persistence::ComposerDraftKey> {
        self.state
            .selected_session
            .and_then(|selected| {
                self.state
                    .sessions
                    .iter()
                    .find(|session| session.id == selected)
            })
            .map(crate::persistence::ComposerDraftKey::for_session)
    }

    /// Copy the visible composer into its in-memory slot. No I/O happens here;
    /// callers can use this on every real edit and on navigation boundaries.
    pub(in crate::app) fn capture_current_composer_draft(&mut self, cx: &App) -> bool {
        let Some(key) = self.selected_composer_draft_key() else {
            return false;
        };
        let text = self.composer_ui.input.read(cx).content(cx).to_owned();
        self.composer_draft.capture(key, text)
    }

    pub(in crate::app) fn capture_and_save_current_composer_draft(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.capture_current_composer_draft(cx) {
            self.schedule_composer_draft_save(cx);
        }
    }

    /// A project choice in the composer changes where the current unsent task
    /// will run; it is not ordinary task navigation. Carry its draft into a
    /// blank destination instead of letting session activation clear it.
    fn move_composer_draft_after_project_change(
        &mut self,
        source: Option<crate::persistence::ComposerDraftKey>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = source else {
            return;
        };
        let Some(destination) = self.selected_composer_draft_key() else {
            return;
        };
        if self.composer_draft.move_plain_draft(source, destination) {
            self.restore_selected_composer_draft(cx);
            self.schedule_composer_draft_save(cx);
        }
    }

    pub(in crate::app) fn select_project_from_composer(
        &mut self,
        project_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        let source = self.selected_composer_draft_key();
        self.select_project(project_id, cx);
        self.move_composer_draft_after_project_change(source, cx);
    }

    pub(in crate::app) fn create_projectless_session_from_composer(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let source = self.selected_composer_draft_key();
        self.create_projectless_session(cx);
        self.move_composer_draft_after_project_change(source, cx);
    }

    /// Submission consumes the active draft before a blank session gains a
    /// durable session identity, so its project-scoped text cannot reappear
    /// the next time the user opens New Task.
    pub(in crate::app) fn discard_current_composer_draft(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.selected_composer_draft_key() else {
            return;
        };
        if self.composer_draft.remove(key) {
            self.schedule_composer_draft_save(cx);
        }
    }

    pub(in crate::app) fn remove_composer_draft(
        &mut self,
        key: crate::persistence::ComposerDraftKey,
        cx: &mut Context<Self>,
    ) {
        if self.composer_draft.remove(key) {
            self.schedule_composer_draft_save(cx);
        }
    }

    /// Replace the global input entity with the newly selected task's draft.
    /// The lookup is entirely in memory; attachments carry their cached file
    /// metadata so a session switch never stats their paths.
    pub(in crate::app) fn restore_selected_composer_draft(&mut self, cx: &mut Context<Self>) {
        let key = self.selected_composer_draft_key();
        let text = self.composer_draft.restore(key);
        self.composer_ui
            .input
            .update(cx, |input, cx| input.set_content(text, cx));
        cx.notify();
    }

    pub(in crate::app) fn flush_composer_draft(
        &mut self,
        cx: &App,
    ) -> impl std::future::Future<Output = ()> + 'static + use<> {
        self.capture_current_composer_draft(cx);
        let generation = self.composer_draft.next_save_generation();
        let save = self.composer_draft.save_snapshot(generation);
        let task = cx.background_executor().spawn(async move { save() });
        async move {
            let _ = task.await;
        }
    }

    /// Debounce disk traffic while keeping serialization and filesystem I/O on
    /// the background executor. Generation checks also make detached timers
    /// and out-of-order writes harmless.
    pub(in crate::app) fn schedule_composer_draft_save(&mut self, cx: &mut Context<Self>) {
        let generation = self.composer_draft.next_save_generation();
        cx.spawn(async move |michelle, cx| {
            cx.background_executor()
                .timer(COMPOSER_DRAFT_SAVE_DELAY)
                .await;
            let Some(save) = michelle
                .update(cx, |michelle, cx| {
                    if michelle.composer_draft.draft_save_generation != generation {
                        return None;
                    }
                    michelle.capture_current_composer_draft(cx);
                    Some(michelle.composer_draft.save_snapshot(generation))
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let result = cx.background_executor().spawn(async move { save() }).await;
            if let Err(error) = result {
                let _ = michelle.update(cx, |michelle, cx| {
                    michelle.show_toast(tr!("errors.save_local_state", error = error));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
