//! Resolve the same provider options for the composer and command palette.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::app) enum ModelTrait {
    Reasoning,
    ServiceTier,
    ContextWindow,
}

pub(in crate::app) struct TraitChoice {
    pub kind: ModelTrait,
    pub id: String,
    pub label: String,
    pub selected: bool,
}

struct ModelTraits<'a> {
    model: &'a ProviderModel,
    trigger_label: String,
    fast: bool,
    selected_effort: Option<String>,
    selected_tier: String,
    selected_window: Option<String>,
}

impl ModelTraits<'_> {
    fn choices(&self) -> Vec<TraitChoice> {
        let model = self.model;
        let mut choices = Vec::new();
        let mut add =
            |kind, id: &str, label: &str, current: Option<&str>, default: Option<&str>| {
                choices.push(TraitChoice {
                    kind,
                    id: id.to_owned(),
                    label: if Some(id) == default {
                        format!("{label} ({})", tr!("common.default"))
                    } else {
                        label.to_owned()
                    },
                    selected: Some(id) == current,
                });
            };
        for option in &model.reasoning_efforts {
            add(
                ModelTrait::Reasoning,
                &option.id,
                &option.label,
                self.selected_effort.as_deref(),
                model.default_reasoning_effort.as_deref(),
            );
        }
        if !model.service_tiers.is_empty() {
            let default = Some(model.default_service_tier.as_deref().unwrap_or("default"));
            add(
                ModelTrait::ServiceTier,
                "default",
                &tr!("models.standard"),
                Some(&self.selected_tier),
                default,
            );
            for option in &model.service_tiers {
                add(
                    ModelTrait::ServiceTier,
                    &option.id,
                    &option.label,
                    Some(&self.selected_tier),
                    default,
                );
            }
        }
        for option in &model.context_windows {
            add(
                ModelTrait::ContextWindow,
                &option.id,
                &option.label,
                self.selected_window.as_deref(),
                model.default_context_window.as_deref(),
            );
        }
        choices
    }
}

impl Michelle {
    fn model_traits(&self) -> Option<ModelTraits<'_>> {
        let session = self.selected_session()?;
        let model = self.model_metadata_for_session(session)?;
        if model.reasoning_efforts.is_empty()
            && model.service_tiers.is_empty()
            && model.context_windows.is_empty()
        {
            return None;
        }

        let cursor_suffix = (session.provider == ProviderKind::Cursor)
            .then(|| self.model_for_session(session))
            .flatten()
            .and_then(|requested| {
                self.provider_probe(session.provider).and_then(|probe| {
                    michelle_protocol::model_catalog::cursor_catalog_model(&probe.models, requested)
                })
            })
            .map(|matched| matched.suffix)
            .unwrap_or_default();
        let suffix_effort = michelle_protocol::model_catalog::cursor_suffix_reasoning_effort(
            &cursor_suffix,
            &model.reasoning_efforts,
        );
        let suffix_tier = michelle_protocol::model_catalog::cursor_suffix_service_tier(
            &cursor_suffix,
            &model.service_tiers,
        );

        let selected_effort = session
            .reasoning_effort
            .as_deref()
            .filter(|selected| {
                model
                    .reasoning_efforts
                    .iter()
                    .any(|option| option.id == *selected)
            })
            .or(suffix_effort.as_deref())
            .or(model.default_reasoning_effort.as_deref())
            .or_else(|| {
                model
                    .reasoning_efforts
                    .first()
                    .map(|option| option.id.as_str())
            })
            .map(str::to_owned);
        let effort_label = selected_effort.as_deref().and_then(|selected| {
            model
                .reasoning_efforts
                .iter()
                .find(|option| option.id == selected)
                .map(|option| option.label.clone())
        });

        let selected_tier = session
            .service_tier
            .as_deref()
            .filter(|selected| {
                *selected == "default"
                    || model
                        .service_tiers
                        .iter()
                        .any(|option| option.id == *selected)
            })
            .or(suffix_tier.as_deref())
            .or(model.default_service_tier.as_deref())
            .unwrap_or("default")
            .to_owned();
        let tier_label = if selected_tier == "default" {
            tr!("models.standard")
        } else {
            model
                .service_tiers
                .iter()
                .find(|option| option.id == selected_tier)
                .map(|option| option.label.clone())
                .unwrap_or_else(|| selected_tier.clone())
        };
        let selected_window = session
            .context_window
            .as_deref()
            .filter(|selected| {
                model
                    .context_windows
                    .iter()
                    .any(|option| option.id == *selected)
            })
            .or(model.default_context_window.as_deref())
            .or_else(|| {
                model
                    .context_windows
                    .first()
                    .map(|option| option.id.as_str())
            })
            .map(str::to_owned);
        // A non-default window changes what the session costs and how much it
        // can hold, so it reads on the chip rather than only inside the menu.
        let window_label = selected_window
            .as_deref()
            .filter(|selected| model.default_context_window.as_deref() != Some(selected))
            .and_then(|selected| {
                model
                    .context_windows
                    .iter()
                    .find(|option| option.id == selected)
                    .map(|option| option.label.clone())
            });

        let fast = selected_tier == "fast" || tier_label.eq_ignore_ascii_case("fast");
        let trigger_label = match (
            effort_label.unwrap_or_else(|| tier_label.clone()),
            window_label,
        ) {
            (label, Some(window)) => format!("{label} · {window}"),
            (label, None) => label,
        };
        Some(ModelTraits {
            model,
            trigger_label,
            fast,
            selected_effort,
            selected_tier,
            selected_window,
        })
    }

    pub(in crate::app) fn model_trait_choices(&self) -> Vec<TraitChoice> {
        self.model_traits()
            .map(|traits| traits.choices())
            .unwrap_or_default()
    }

    pub(in crate::app) fn apply_model_trait(
        &mut self,
        kind: ModelTrait,
        id: String,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ModelTrait::Reasoning => self.set_reasoning_effort(id, cx),
            ModelTrait::ServiceTier => self.set_service_tier(id, cx),
            ModelTrait::ContextWindow => self.set_context_window(id, cx),
        }
    }

    pub(in crate::app) fn render_model_traits_control(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let traits = self.model_traits()?;
        let theme = Theme::current(cx);
        Some(
            MenuChip::new("model-traits")
                .text_style(TextStyle::SUBHEADLINE)
                .when(traits.fast, |trigger| {
                    trigger.icon("bolt", theme.text_secondary)
                })
                .label(traits.trigger_label)
                .caret(false)
                .track_focus(&self.composer_ui.reasoning_focus)
                .tab_stop(true)
                .selected(self.command_palette.showing_options(OptionMenu::Reasoning))
                .on_activation(cx, |this, window, cx| {
                    this.toggle_model_traits_action(&ToggleModelTraits, window, cx);
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use michelle_protocol::model::ProviderModelOption;

    #[test]
    fn trait_choices_keep_defaults_distinct_from_current_values() {
        let model = ProviderModel::new("test", "Test")
            .reasoning(
                [
                    ProviderModelOption::new("low", "Low"),
                    ProviderModelOption::new("high", "High"),
                ],
                "low",
            )
            .service_tiers([ProviderModelOption::new("fast", "Fast")], "default")
            .context_windows([ProviderModelOption::new("long", "Long")], "long");
        let choices = ModelTraits {
            model: &model,
            trigger_label: "High".into(),
            fast: true,
            selected_effort: Some("high".into()),
            selected_tier: "fast".into(),
            selected_window: Some("long".into()),
        }
        .choices();
        assert_eq!(
            choices
                .iter()
                .map(|choice| (choice.id.as_str(), choice.selected))
                .collect::<Vec<_>>(),
            [
                ("low", false),
                ("high", true),
                ("default", false),
                ("fast", true),
                ("long", true)
            ]
        );
        assert!(choices[0].label.contains(&tr!("common.default")));
        assert!(choices[2].label.contains(&tr!("common.default")));
        assert_eq!(choices[1].label, "High");
    }
}
