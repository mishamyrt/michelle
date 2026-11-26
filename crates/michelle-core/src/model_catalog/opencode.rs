//! Model and primary-agent discovery for the adopted OpenCode service.

use std::path::Path;

use crate::model::{ProviderAgentPreset, ProviderModel};
use crate::opencode_api::{self, AgentInfo, AgentMode, ModelInfo};
use crate::opencode_service;

const DEFAULT_AGENT: &str = "build";

/// The service's model and primary-agent catalogs.
///
/// Starts the shared service if needed, so a fresh installation can offer
/// models before the first session. Failed discovery still uses the disk cache.
pub(crate) fn discover_catalog(
    binary: &Path,
) -> (Vec<ProviderModel>, Option<Vec<ProviderAgentPreset>>) {
    let Ok(service) = opencode_service::shared(binary) else {
        return (Vec::new(), None);
    };
    let endpoint = service.endpoint();
    // No directory: both catalogs are global, and scoping them would only pin
    // them to whichever workspace asked first.
    let models = opencode_api::list_models(&endpoint, None)
        .map(|models| catalog_models(&models))
        .unwrap_or_default();
    let presets = opencode_api::list_agents(&endpoint, None)
        .ok()
        .map(|agents| agent_presets(&agents));
    (models, presets)
}

fn catalog_models(models: &[ModelInfo]) -> Vec<ProviderModel> {
    models
        .iter()
        .filter(|model| model.enabled)
        .filter_map(|model| {
            let provider = model.provider_id.trim();
            let id = model.id.trim();
            if provider.is_empty() || id.is_empty() {
                return None;
            }
            let name = model.name.trim();
            let name = if name.is_empty() { id } else { name };
            let catalog = ProviderModel::new(format!("{provider}/{id}"), name)
                .sub_provider(super::display_name_from_slug(provider));
            // A model's variants ARE its reasoning-effort ladder: the ids are
            // `low`/`medium`/`high`/`max`/`minimal`/`xhigh`/`none`/`thinking`,
            // and the chosen one rides on `ModelRef::variant`. Dropping them
            // left the effort control empty for every OpenCode model.
            Some(super::with_variant_efforts(
                catalog,
                model.variants.iter().map(|variant| variant.id.as_str()),
            ))
        })
        .collect()
}

/// Only agents a session can actually be STARTED as.
///
/// `subagent` entries are dispatch targets rather than session compositions,
/// and the hidden primaries (`title`, `summary`, `compaction`) are the
/// service's own internal agents.
fn agent_presets(agents: &[AgentInfo]) -> Vec<ProviderAgentPreset> {
    agents
        .iter()
        .filter(|agent| matches!(agent.mode, AgentMode::Primary | AgentMode::All) && !agent.hidden)
        .filter_map(|agent| {
            let id = agent.id.trim();
            if id.is_empty() {
                return None;
            }
            let name = agent.name.trim();
            let mut preset = ProviderAgentPreset::new(id, if name.is_empty() { id } else { name });
            preset.is_default = id == DEFAULT_AGENT;
            preset.description = agent
                .description
                .as_deref()
                .map(str::trim)
                .filter(|description| !description.is_empty())
                .map(str::to_owned);
            Some(preset)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_models_are_addressed_by_provider_and_id() {
        let models: Vec<ModelInfo> = serde_json::from_value(json!([
            {
                "id": "gemini-3.8-flash",
                "modelID": "gemini-3.8-flash",
                "providerID": "github-copilot",
                "name": "Gemini 3.8 Flash",
                "status": "active",
                "enabled": true,
                "limit": {"context": 1_048_576, "output": 65_536}
            },
            {
                "id": "deepseek-v4-flash-vision-exp",
                "modelID": "deepseek-v4-flash-vision-exp",
                "providerID": "deepseek",
                "name": "DeepSeek V4 Flash Vision Exp",
                "status": "beta",
                "enabled": true,
                "limit": {"context": 128_000, "output": 8_000}
            },
            {
                "id": "retired",
                "modelID": "retired",
                "providerID": "opencode",
                "name": "Retired",
                "status": "active",
                "enabled": false,
                "limit": {"context": 0, "output": 0}
            }
        ]))
        .expect("the model catalogue should decode");

        let models = catalog_models(&models);

        assert_eq!(models.len(), 2, "{models:#?}");
        assert_eq!(models[0].id, "github-copilot/gemini-3.8-flash");
        assert_eq!(models[0].name, "Gemini 3.8 Flash");
        assert_eq!(models[0].sub_provider.as_deref(), Some("Github Copilot"));
        // A beta model is still selectable; only a disabled one is not.
        assert_eq!(models[1].id, "deepseek/deepseek-v4-flash-vision-exp");
    }

    #[test]
    fn agent_presets_keep_only_startable_primaries() {
        let agents: Vec<AgentInfo> = serde_json::from_value(json!([
            {"id": "build", "name": "Build", "mode": "primary", "hidden": false,
             "description": "The default agent."},
            {"id": "plan", "name": "Plan", "mode": "primary", "hidden": false},
            {"id": "general", "name": "General", "mode": "subagent", "hidden": false},
            {"id": "title", "name": "Title", "mode": "primary", "hidden": true},
            {"id": "review", "name": "Review", "mode": "all", "hidden": false}
        ]))
        .expect("the agent roster should decode");

        let presets = agent_presets(&agents);

        assert_eq!(
            presets
                .iter()
                .map(|preset| preset.id.as_str())
                .collect::<Vec<_>>(),
            vec!["build", "plan", "review"]
        );
        assert!(presets[0].is_default);
        assert_eq!(
            presets[0].description.as_deref(),
            Some("The default agent.")
        );
        assert!(!presets[1].is_default);
    }

    /// Run with the service stopped to cover discovery before the first session.
    /// No session is created and no prompt is sent.
    #[test]
    #[ignore = "requires OpenCode 2; may start its background service"]
    fn discovers_the_real_model_and_agent_catalog() {
        let binary =
            crate::command_env::find_executable("opencode").expect("opencode is not installed");
        let (models, presets) = discover_catalog(&binary);
        assert!(!models.is_empty(), "the service should expose models");
        assert!(models.iter().all(|model| model.id.contains('/')));
        let presets = presets.expect("the service should expose agents");
        assert!(presets.iter().any(|preset| preset.id == DEFAULT_AGENT));
    }
}

#[cfg(test)]
mod discovery_smoke {
    /// Proves the picker is actually populated against a live service, which a
    /// unit test over canned JSON cannot.
    #[test]
    #[ignore = "requires OpenCode 2; may start its background service"]
    fn discovers_models_from_the_adopted_service() {
        let (models, presets) = super::discover_catalog(std::path::Path::new("opencode"));
        println!(
            "models={} presets={:?}",
            models.len(),
            presets.as_ref().map(Vec::len)
        );
        let with_efforts: Vec<_> = models
            .iter()
            .filter(|model| !model.reasoning_efforts.is_empty())
            .collect();
        println!("with efforts={}", with_efforts.len());
        for model in with_efforts.iter().take(4) {
            println!(
                "  {} -> {:?} (default {:?})",
                model.id,
                model
                    .reasoning_efforts
                    .iter()
                    .map(|effort| effort.id.as_str())
                    .collect::<Vec<_>>(),
                model.default_reasoning_effort
            );
        }
        assert!(!models.is_empty(), "expected a non-empty model catalog");
        assert!(
            !with_efforts.is_empty(),
            "expected some models to expose variants"
        );
    }
}
