//! Settings operations and transient state. Persisted values remain in PersistedState.
use super::*;

pub(in crate::app) struct SettingsModel {
    pub(in crate::app) daemon_hostname: String,
    pub(in crate::app) themes: Vec<ThemeDefinition>,
    pub(in crate::app) themes_pending: bool,
    pub(in crate::app) daemon_reconfigure_pending: bool,
    pub(in crate::app) providers: providers::ProviderCatalog,
    pub(in crate::app) permissions: permissions::PermissionState,
    pub(in crate::app) plan: plan_usage::PlanUsageState,
}

impl Michelle {
    pub(super) fn daemon_exposure_from_fields(
        &self,
        cx: &App,
    ) -> Result<michelle_client::DaemonExposureSettings, String> {
        let port = self
            .settings_ui
            .daemon_port_input
            .read(cx)
            .content()
            .trim()
            .parse::<u16>()
            .map_err(|_| tr!("daemon.invalid_port"))?;
        if port == 0 {
            return Err(tr!("daemon.invalid_port"));
        }
        let origins = self
            .settings_ui
            .daemon_origins_input
            .read(cx)
            .content()
            .to_owned();
        let mut settings = self.state.app_settings.daemon_exposure.clone();
        settings.port = port;
        settings
            .with_allowed_origins_text(&origins)
            .and_then(michelle_client::DaemonExposureSettings::validate)
            .map_err(|error| error.to_string())
    }

    pub(super) fn daemon_exposure_fields_dirty(&self, cx: &App) -> bool {
        self.daemon_exposure_from_fields(cx)
            .map(|settings| {
                settings.port != self.state.app_settings.daemon_exposure.port
                    || settings.allowed_origins
                        != self.state.app_settings.daemon_exposure.allowed_origins
            })
            .unwrap_or(true)
    }

    pub(super) fn set_daemon_exposure_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if !enabled {
            self.settings_ui.daemon_token_revealed = false;
        }
        let settings = if enabled {
            match self.daemon_exposure_from_fields(cx) {
                Ok(mut settings) => {
                    settings.enabled = true;
                    settings
                }
                Err(error) => {
                    self.show_toast(tr!("daemon.invalid_settings", error = error));
                    return;
                }
            }
        } else {
            let mut settings = self.state.app_settings.daemon_exposure.clone();
            settings.enabled = false;
            settings
        };
        self.apply_daemon_exposure(settings, cx);
    }

    pub(in crate::app) fn apply_daemon_exposure_fields(&mut self, cx: &mut Context<Self>) {
        let settings = match self.daemon_exposure_from_fields(cx) {
            Ok(settings) => settings,
            Err(error) => {
                self.show_toast(tr!("daemon.invalid_settings", error = error));
                return;
            }
        };
        self.apply_daemon_exposure(settings, cx);
    }

    pub(super) fn regenerate_daemon_token(&mut self, cx: &mut Context<Self>) {
        let mut settings = match self.daemon_exposure_from_fields(cx) {
            Ok(settings) => settings,
            Err(error) => {
                self.show_toast(tr!("daemon.invalid_settings", error = error));
                return;
            }
        };
        settings.token = michelle_client::DaemonExposureSettings::new_token();
        self.settings_ui.daemon_token_revealed = false;
        self.apply_daemon_exposure(settings, cx);
    }

    pub(super) fn apply_daemon_exposure(
        &mut self,
        settings: michelle_client::DaemonExposureSettings,
        cx: &mut Context<Self>,
    ) {
        if self.settings.daemon_reconfigure_pending
            || settings == self.state.app_settings.daemon_exposure
        {
            return;
        }
        if self.daemon.is_remote() {
            self.show_toast(tr!("daemon.external_description"));
            return;
        }
        if self
            .state
            .sessions
            .iter()
            .any(|session| !matches!(session.status, SessionStatus::Idle | SessionStatus::Failed))
        {
            self.show_toast(tr!("daemon.stop_active_tasks"));
            return;
        }

        let needs_restart = self.state.app_settings.daemon_exposure.enabled || settings.enabled;
        if !needs_restart {
            self.state.app_settings.daemon_exposure = settings;
            self.save();
            cx.notify();
            return;
        }

        self.settings.daemon_reconfigure_pending = true;
        let daemon = self.daemon.clone();
        let applied = settings.clone();
        let restart = cx
            .background_executor()
            .spawn(async move { daemon.reconfigure(settings) });
        cx.spawn(async move |this, cx| {
            let result = restart.await;
            let _ = this.update(cx, |this, cx| {
                this.settings.daemon_reconfigure_pending = false;
                match result {
                    Ok(()) => {
                        this.state.app_settings.daemon_exposure = applied.clone();
                        this.sessions.runtime.runtimes.clear();
                        this.settings_ui.daemon_port_input.update(cx, |input, cx| {
                            input.set_content(applied.port.to_string(), cx)
                        });
                        this.settings_ui
                            .daemon_origins_input
                            .update(cx, |input, cx| {
                                input.set_content(applied.allowed_origins_text(), cx)
                            });
                        this.save();
                    }
                    Err(error) => {
                        this.show_toast(tr!("daemon.restart_failed", error = error.to_string()))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn set_sidebar_gesture(&mut self, gesture: SidebarGesture, cx: &mut Context<Self>) {
        if self.state.app_settings.sidebar_gesture == gesture {
            return;
        }
        self.state.app_settings.sidebar_gesture = gesture;
        self.shell_ui.sidebar_swipe = Default::default();
        self.save();
        cx.notify();
    }

    pub(super) fn set_render_math(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.state.app_settings.render_math == enabled {
            return;
        }
        self.state.app_settings.render_math = enabled;
        self.remeasure_font_sized_surfaces();
        self.save();
        cx.notify();
    }

    pub(super) fn set_content_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = michelle_client::persistence::sanitized_content_font_size(size);
        if self.state.app_settings.content_font_size == size {
            return;
        }
        self.state.app_settings.content_font_size = size;
        self.reset_transcript_rows(self.transcript_row_count());
        self.save();
        cx.notify();
    }

    pub(super) fn set_code_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = michelle_client::persistence::sanitized_code_font_size(size);
        if self.state.app_settings.code_font_size == size {
            return;
        }
        self.state.app_settings.code_font_size = size;
        self.remeasure_font_sized_surfaces();
        self.save();
        cx.notify();
    }

    /// Drop every cached row height that a font size participates in. The
    /// virtualized lists remember measured heights, so a stale entry would
    /// misplace scroll anchors until the row happened to remeasure. The
    /// sidebar list keeps its uniform row height and needs no reset.
    pub(super) fn remeasure_font_sized_surfaces(&self) {
        self.reset_transcript_rows(self.transcript_row_count());
        let line_count = self
            .right_panel_model
            .diff_snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.lines.len());
        self.right_panel_ui.diff_list_state.reset(line_count);
        self.right_panel_ui
            .diff_tree_list_state
            .reset(self.right_panel_ui.diff_tree_rows.borrow().len());
        self.skills_ui
            .list_state
            .reset(self.skills_ui.rows.borrow().len());
    }

    /// Commit the binary override edit for the expanded provider: empty means
    /// detect from PATH. Re-detects that provider and refreshes every catalog
    /// keyed by the executable path.
    pub(in crate::app) fn apply_provider_path_override(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.settings_ui.expanded_provider else {
            return;
        };
        let text = self
            .settings_ui
            .provider_path_input
            .read(cx)
            .content()
            .trim()
            .to_owned();
        let current = self
            .state
            .provider_binary_overrides
            .get(&provider)
            .cloned()
            .unwrap_or_default();
        if text == current {
            return;
        }
        if text.is_empty() {
            self.state.provider_binary_overrides.remove(&provider);
        } else {
            self.state.provider_binary_overrides.insert(provider, text);
        }
        self.save();
        self.refresh_provider_detection(Some(provider));
        self.refresh_composer_sources(cx);
        cx.notify();
    }

    /// Providers switched off here stop offering models to new sessions;
    /// sessions already locked to them keep working.
    pub(super) fn set_provider_enabled(
        &mut self,
        provider: ProviderKind,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if enabled {
            self.state
                .disabled_providers
                .retain(|kind| *kind != provider);
        } else if !self.state.disabled_providers.contains(&provider) {
            self.state.disabled_providers.push(provider);
        }
        if !enabled
            && let Some(fallback) = ProviderKind::ALL
                .into_iter()
                .find(|kind| self.provider_enabled(*kind))
        {
            // New work must land somewhere usable: move the new-session
            // default and any unstarted drafts off the switched-off provider.
            // The remembered model belongs to the old provider, so it resets
            // with it.
            if self.state.last_provider == provider {
                self.state.last_provider = fallback;
                self.state.last_model = None;
                self.state.last_reasoning_effort = None;
                self.state.last_service_tier = None;
                self.state.last_context_window = None;
            }
            let draft_ids = self
                .state
                .sessions
                .iter()
                .filter(|session| session.provider == provider && !session.has_started())
                .map(|session| session.id)
                .collect::<Vec<_>>();
            for id in draft_ids {
                if let Some(session) = self.state.session_mut(id) {
                    session.provider = fallback;
                    session.model = None;
                    session.reasoning_effort = None;
                    session.service_tier = None;
                    session.context_window = None;
                }
            }
        }
        self.save();
        cx.notify();
    }

    pub(super) fn resolved_theme(&self, cx: &App) -> Theme {
        ThemeDefinition::resolve(
            &self.settings.themes,
            &self.state.app_settings,
            cx.window_appearance(),
        )
    }

    pub(in crate::app) fn apply_theme(&self, animate: bool, window: &mut Window, cx: &mut App) {
        with_theme_window::<Self>(animate, window, cx, |animate, window, cx| {
            crate::theme::apply_theme_preference(
                &self.state.app_settings,
                &self.settings.themes,
                animate,
                window,
                cx,
            );
        });
    }

    pub(in crate::app) fn load_themes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async { crate::theme::load_themes() });
        cx.spawn_in(window, async move |this, cx| {
            let themes = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.settings.themes_pending = false;
                this.settings.themes.extend(themes);
                if this.resolved_theme(cx) != Theme::current(cx) {
                    this.apply_theme(false, window, cx);
                }
                this.reveal_theme_choices();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn import_theme(&mut self, cx: &mut Context<Self>) {
        if self.settings.themes_pending {
            return;
        }
        self.settings.themes_pending = true;
        cx.notify();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("settings.import_theme").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(paths)) => match paths.and_then(|paths| paths.into_iter().next()) {
                    Some(path) => cx
                        .background_executor()
                        .spawn(async move { crate::theme::import_theme(&path) })
                        .await
                        .map(Some),
                    None => Ok(None),
                },
                _ => Err(std::io::Error::other("Could not open theme picker")),
            };
            let _ = this.update(cx, |this, cx| {
                this.settings.themes_pending = false;
                match result {
                    Ok(Some(theme)) => {
                        let file = theme.file.clone();
                        this.show_success_toast(tr!(
                            "settings.theme_imported",
                            name = theme.name.clone()
                        ));
                        ThemeDefinition::insert_custom(&mut this.settings.themes, theme);
                        for dark in [false, true] {
                            this.reveal_theme(dark, &file);
                        }
                    }
                    Ok(None) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                        this.show_toast(tr!("settings.invalid_theme"));
                    }
                    Err(error) => {
                        this.show_toast(tr!(
                            "settings.theme_import_failed",
                            error = error.to_string()
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn set_theme(
        &mut self,
        dark: bool,
        file: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = &mut self.state.app_settings;
        let choice = if dark {
            &mut settings.dark_theme
        } else {
            &mut settings.light_theme
        };
        if *choice == file {
            return;
        }
        *choice = file;
        if self.resolved_theme(cx) != Theme::current(cx) {
            self.apply_theme(false, window, cx);
        }
        self.save();
        cx.notify();
    }

    pub(super) fn set_color_scheme(
        &mut self,
        preference: ThemePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.app_settings.theme == preference {
            return;
        }
        self.state.app_settings.theme = preference;
        self.apply_theme(true, window, cx);
        self.save();
        cx.notify();
    }

    pub(super) fn set_language(
        &mut self,
        language: crate::i18n::AppLanguage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.app_settings.language == language {
            return;
        }

        self.state.app_settings.language = language;
        crate::i18n::set_language(language);

        self.composer_ui.input.update(cx, |input, cx| {
            input.set_placeholder(tr!("input.do_anything"), cx)
        });
        self.model_picker_ui.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("input.search_models"), cx)
        });
        self.branch_picker_ui.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("input.search_branches"), cx)
        });
        self.branch_picker_ui.create_input.update(cx, |input, cx| {
            input.set_placeholder(tr!("input.new_branch_name"), cx)
        });
        self.project_picker_ui.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("input.search_projects"), cx)
        });
        self.skills_ui.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("skills.search"), cx)
        });
        self.settings_ui
            .provider_path_input
            .update(cx, |input, cx| {
                input.set_placeholder(tr!("input.detected_automatically"), cx)
            });
        self.usage_ui.project_filter.update(cx, |input, cx| {
            input.set_placeholder(tr!("input.filter_projects"), cx)
        });
        self.refresh_command_palette_localized_text(cx);
        self.refresh_file_search_localized_text(cx);
        self.refresh_transcript_search_localized_text(cx);
        for terminal in self.right_panel_model.terminals.values() {
            terminal.update(cx, |terminal, cx| terminal.refresh_localized_text(cx));
        }
        for probe in &mut self.settings.providers.probes {
            probe.models = crate::model_catalog::fallback_models(probe.provider);
        }
        self.refresh_provider_detection(None);
        self.invalidate_composer_sources(cx);

        crate::set_app_menus(cx);
        window.set_window_title(&tr!("settings.title"));
        self.save();
        window.refresh();
        cx.notify();
    }
}

// Only the workspace owns the snapshot and Metal overlay. The theme itself
// is published once for all windows, including the one that initiated the change.
fn with_theme_window<Workspace: 'static>(
    animate: bool,
    window: &mut Window,
    cx: &mut App,
    apply: impl Fn(bool, &mut Window, &mut App),
) {
    if !animate || window.window_handle().downcast::<Workspace>().is_some() {
        apply(animate, window, cx);
        return;
    }
    if let Some(workspace) = cx
        .windows()
        .into_iter()
        .find(|handle| handle.downcast::<Workspace>().is_some())
        && workspace
            .update(cx, |_, window, cx| apply(true, window, cx))
            .is_ok()
    {
        return;
    }
    apply(false, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn only_the_workspace_can_host_an_animated_theme_change(cx: &mut gpui::TestAppContext) {
        struct Workspace;
        impl Render for Workspace {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let target = |window: &mut Window, cx: &mut App| {
            let result = Cell::new(None);
            with_theme_window::<Workspace>(true, window, cx, |animate, host, _| {
                assert!(
                    result
                        .replace(Some((animate, host.window_handle())))
                        .is_none()
                );
            });
            result.get().unwrap()
        };
        let settings = cx.add_empty_window();
        let settings_handle = settings.update(|window, _| window.window_handle());
        assert_eq!(settings.update(target), (false, settings_handle));

        let (_, workspace) = settings.cx.add_window_view(|_, _| Workspace);
        let handle = workspace.update(|window, _| window.window_handle());
        assert_eq!(workspace.update(target), (true, handle));
        assert_eq!(settings.update(target), (true, handle));
    }
}
