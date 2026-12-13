use super::*;

impl Michelle {
    pub(super) fn prompt_remove_project(
        &mut self,
        project_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self
            .state
            .projects
            .iter()
            .find(|project| project.id == project_id && !project.is_projectless())
        else {
            return;
        };
        let confirmation = confirm_removal(self.state.project_name(project), window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = confirmation.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let folder = this.state.sidebar_group_for_project(project_id);
                if confirmed && this.remove_sidebar_project(project_id, cx) {
                    if let Some(id) = folder {
                        this.focus_sidebar_row(SidebarScope::Folder(id).row(), window, cx);
                    } else {
                        this.focus_sidebar_scope(window, cx);
                    }
                } else {
                    this.focus_sidebar_row(
                        SidebarRow::Header(SidebarGroup::Project(project_id)),
                        window,
                        cx,
                    );
                }
            });
        })
        .detach();
    }
}

fn confirm_removal(
    name: &str,
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    crate::platform::prompt_destructive(
        window,
        cx,
        &tr!("sidebar.remove_project_title", name = name),
        &tr!("sidebar.remove_project_description"),
        &tr!("common.cancel"),
        &tr!("common.remove"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn only_remove_confirms_project_removal(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        for (button, expected) in [(tr!("common.cancel"), false), (tr!("common.remove"), true)] {
            let answer = cx.update(|window, cx| confirm_removal("Michelle", window, cx));
            let (title, detail) = cx.pending_prompt().unwrap();
            assert!(title.contains("Michelle"));
            assert_eq!(detail, tr!("sidebar.remove_project_description"));
            cx.simulate_prompt_answer(&button);
            assert_eq!(futures_lite::future::block_on(answer), expected);
        }
    }
}
