use super::*;
use gpui::{PromptButton, PromptLevel};

impl Michelle {
    pub(super) fn custom_theme_menu(
        &self,
        card: Stateful<Div>,
        definition: &ThemeDefinition,
        dark: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("theme-menu-{dark}-{index}");
        let menu = self.settings_menu_handle(id.clone(), cx);
        let keyboard_menu = menu.clone();
        let weak = cx.entity().downgrade();
        let file = definition
            .file
            .clone()
            .expect("custom theme has a filename");
        context_menu(
            card.capture_key_down(move |event, window, cx| {
                let key = &event.keystroke;
                if key.key == "contextmenu"
                    || (key.key == "f10" && key.modifiers.shift)
                    || (key.key == "enter" && key.modifiers.control)
                {
                    keyboard_menu.open_context_menu(window, cx);
                    cx.stop_propagation();
                }
            }),
            id,
            &menu,
            move |_| {
                let weak = weak.clone();
                let file = file.clone();
                vec![MenuItem::new(
                    tr!("settings.delete_theme"),
                    move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.confirm_theme_deletion(&file, window, cx);
                        });
                    },
                )]
            },
        )
    }

    fn confirm_theme_deletion(&mut self, file: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.themes_pending {
            return;
        }
        let Some(theme) = self
            .settings
            .themes
            .iter()
            .find(|theme| theme.is_custom() && theme.file.as_deref() == Some(file))
        else {
            return;
        };
        let confirmed = confirm_deletion(theme, &self.state.app_settings, window, cx);
        let file = file.to_owned();
        self.settings.themes_pending = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = if confirmed.await {
                let target = file.clone();
                Some(
                    cx.background_executor()
                        .spawn(async move { crate::theme::delete_theme(&target) })
                        .await,
                )
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                this.settings.themes_pending = false;
                cx.notify();
                match result {
                    None => return,
                    Some(Err(error)) => {
                        this.show_toast(tr!(
                            "settings.theme_delete_failed",
                            error = error.to_string()
                        ));
                        return;
                    }
                    Some(Ok(())) => {}
                }
                if ThemeDefinition::forget_custom(
                    &mut this.settings.themes,
                    &mut this.state.app_settings,
                    &file,
                ) {
                    this.save();
                    this.reveal_theme_choices();
                    // Settings may have closed while removing the file. Applying from
                    // any remaining window updates all of them.
                    if this.resolved_theme(cx) != Theme::current(cx)
                        && let Some(handle) = cx.windows().into_iter().next()
                    {
                        let _ =
                            handle.update(cx, |_, window, cx| this.apply_theme(false, window, cx));
                    }
                }
            });
        })
        .detach();
    }
}

fn confirm_deletion(
    theme: &ThemeDefinition,
    settings: &crate::persistence::AppSettings,
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    let detail = if settings.light_theme == theme.file || settings.dark_theme == theme.file {
        tr!("settings.delete_theme_selected")
    } else {
        tr!("settings.delete_theme_description")
    };
    let answer = window.prompt(
        PromptLevel::Warning,
        &tr!("settings.delete_theme_title", name = &theme.name),
        Some(&detail),
        &[
            PromptButton::cancel(tr!("common.cancel")),
            PromptButton::new(tr!("common.delete")),
        ],
        cx,
    );
    async move { matches!(answer.await, Ok(1)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn only_delete_confirms_and_selected_themes_warn_about_reset(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let mut theme = ThemeDefinition::default();
        theme.file = Some("sky.toml".into());
        theme.name = "Sky".into();
        let mut settings = crate::persistence::AppSettings::default();

        let answer = cx.update(|window, cx| confirm_deletion(&theme, &settings, window, cx));
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(title.contains("Sky"));
        assert_eq!(detail, tr!("settings.delete_theme_description"));
        cx.simulate_prompt_answer(&tr!("common.cancel"));
        assert!(!futures_lite::future::block_on(answer));

        settings.dark_theme = theme.file.clone();
        let answer = cx.update(|window, cx| confirm_deletion(&theme, &settings, window, cx));
        let (_, detail) = cx.pending_prompt().unwrap();
        assert_eq!(detail, tr!("settings.delete_theme_selected"));
        cx.simulate_prompt_answer(&tr!("common.delete"));
        assert!(futures_lite::future::block_on(answer));
    }
}
