use super::*;

const DURATION: Duration = Duration::from_millis(180);
const TRAVEL: f32 = 16.0;

/// While moving, the folder header owns a fading preview of its children.
/// Both settled states use the normal virtual list.
pub(in crate::app) struct FolderFold {
    folder: SidebarCollection,
    folded: Rc<Vec<SidebarRow>>,
    expanded: Rc<Vec<SidebarRow>>,
    children: std::ops::Range<usize>,
    started: Instant,
    from: f32,
    closing: bool,
    progress: f32,
    viewport: Pixels,
}

impl FolderFold {
    fn new(
        folder: SidebarCollection,
        closing: bool,
        before: Rc<Vec<SidebarRow>>,
        after: Rc<Vec<SidebarRow>>,
        previous: Option<&Self>,
        now: Instant,
    ) -> Option<Self> {
        let (folded, expanded) = if closing {
            (after, before)
        } else {
            (before, after)
        };
        let count = expanded
            .len()
            .checked_sub(folded.len())
            .filter(|n| *n > 0)?;
        let index = expanded
            .iter()
            .position(|row| *row == SidebarRow::Collection(folder))?;
        let from = previous
            .filter(|fold| fold.folder == folder)
            .map_or(if closing { 1.0 } else { 0.0 }, |fold| fold.fraction(now));
        Some(Self {
            folder,
            folded,
            expanded,
            children: index + 1..index + 1 + count,
            started: now,
            from,
            closing,
            progress: from,
            viewport: Pixels::ZERO,
        })
    }

    fn fraction(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.started).as_secs_f32() / DURATION.as_secs_f32();
        let to = if self.closing { 0.0 } else { 1.0 };
        to + (self.from - to) * (1.0 - t).max(0.0).powi(2)
    }
}

impl Michelle {
    pub(super) fn fold_sidebar_folder(
        &mut self,
        folder: SidebarCollection,
        closing: bool,
        cx: &mut Context<Self>,
    ) {
        let before = self.sidebar_rows_cached();
        self.set_sidebar_collection_collapsed(folder, closing, cx);
        if cx.reduce_motion() {
            return;
        }
        let after = self.sidebar_rows_cached();
        let mut current = self.sidebar_ui.fold.borrow_mut();
        if let Some(fold) = FolderFold::new(
            folder,
            closing,
            before,
            after,
            current.as_ref(),
            Instant::now(),
        ) {
            *current = Some(fold);
        }
    }

    pub(super) fn sidebar_fold_rows(
        &self,
        rows: Rc<Vec<SidebarRow>>,
        now: Instant,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Rc<Vec<SidebarRow>> {
        let mut current = self.sidebar_ui.fold.borrow_mut();
        let Some(fold) = current.as_mut() else {
            return rows;
        };
        let target = if fold.closing {
            &fold.folded
        } else {
            &fold.expanded
        };
        if cx.reduce_motion()
            || cx.has_active_drag()
            || now.duration_since(fold.started) >= DURATION
            || rows != *target
        {
            current.take();
            return rows;
        }
        // Sample before GPUI borrows the list for layout. A folder taller than
        // the viewport only needs to reveal one screen before virtualization resumes.
        fold.viewport = self.sidebar_ui.list_state.viewport_bounds().size.height;
        fold.progress = fold.fraction(now);
        // Only this pane needs display-rate updates, and only until the fold settles.
        window.request_animation_frame();
        fold.folded.clone()
    }

    pub(super) fn sidebar_disclosure(
        &self,
        folder: SidebarCollection,
        collapsed: bool,
    ) -> SidebarDisclosure {
        match self.sidebar_ui.fold.borrow().as_ref() {
            Some(fold) if fold.folder == folder => SidebarDisclosure::Transition(fold.progress),
            _ if collapsed => SidebarDisclosure::Collapsed,
            _ => SidebarDisclosure::Expanded,
        }
    }

    pub(super) fn sidebar_fold_preview(
        &self,
        folder: SidebarCollection,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let current = self.sidebar_ui.fold.borrow();
        let fold = current.as_ref().filter(|fold| fold.folder == folder)?;
        let children = &fold.expanded[fold.children.clone()];
        let row_height = sidebar_row_height(children[0]);
        let height = (row_height * children.len() as f32).min(fold.viewport);
        let visible = ((fold.viewport + px(TRAVEL)) / row_height).ceil() as usize;
        // Move the following folders independently of the fading rows. The
        // preview can overlap them, so it must have no focus or click targets.
        let preview = div()
            .absolute()
            .w_full()
            .top(px(-TRAVEL * (1.0 - fold.progress)))
            .opacity(fold.progress)
            .children(children.iter().take(visible).filter_map(|row| match row {
                SidebarRow::Header(group) => {
                    Some(self.render_sidebar_group_header(*group, false, cx))
                }
                _ => None,
            }));
        Some(
            div()
                .relative()
                .w_full()
                .h(height * fold.progress)
                .child(preview),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_only_reveals_folder_children_and_reverses_without_jumping() {
        let folder = SidebarCollection::Group(Uuid::from_u128(1));
        let header = SidebarRow::Collection(folder);
        let child = SidebarRow::Header(SidebarGroup::Project(Uuid::from_u128(2)));
        let chats = SidebarRow::Header(SidebarGroup::Projectless);
        let closed = Rc::new(vec![header, chats]);
        let open = Rc::new(vec![header, child, chats]);
        let start = Instant::now();
        assert!(
            FolderFold::new(folder, false, closed.clone(), closed.clone(), None, start).is_none()
        );
        let opening =
            FolderFold::new(folder, false, closed.clone(), open.clone(), None, start).unwrap();
        assert_eq!(&opening.expanded[opening.children.clone()], &[child]);
        assert_eq!(opening.fraction(start), 0.0);
        assert_eq!(opening.fraction(start + DURATION), 1.0);
        let halfway = start + DURATION / 2;
        let closing = FolderFold::new(folder, true, open, closed, Some(&opening), halfway).unwrap();
        assert_eq!(opening.fraction(halfway), 0.75);
        assert_eq!(closing.fraction(halfway), opening.fraction(halfway));
        assert!(closing.fraction(halfway + DURATION / 2) < 0.25);
        assert_eq!(closing.fraction(halfway + DURATION), 0.0);
    }
}
