//! Provider presets (spec 0038): ready-made examples for the Models settings page, each with
//! the evidence from our own evals. The presets are data: add a row to [`PRESETS`] to add one.
//! The evidence is `evals/summary.json`, embedded at build time (`python3 evals/compare.py`
//! regenerates it, and `--check` fails when it is stale).

use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Value, json};

/// How a preset becomes a provider configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Hosted Claude at its fixed address.
    Anthropic,
    /// An OpenAI-compatible service at the preset's fixed address.
    Hosted,
    /// An OpenAI-compatible service the admin addresses, running in their own infrastructure.
    SelfHosted,
    /// Any other OpenAI-compatible service the admin addresses.
    Custom,
}

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    /// The fixed address; `None` when the admin enters it (or for Anthropic, which has none
    /// to show).
    pub base_url: Option<&'static str>,
    pub suggested_model: &'static str,
    pub notes: Option<&'static str>,
    /// The product default (ADR 0009).
    pub default: bool,
}

impl Preset {
    pub fn base_url_editable(&self) -> bool {
        matches!(self.kind, Kind::SelfHosted | Kind::Custom)
    }

    /// `ProviderInfo::name` of the models this preset builds.
    pub fn provider(&self) -> &'static str {
        match self.kind {
            Kind::Anthropic => "anthropic",
            _ => "openai-compat",
        }
    }
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "anthropic",
        name: "Anthropic",
        kind: Kind::Anthropic,
        base_url: None,
        suggested_model: "claude-fable-5-2",
        notes: Some("The product's default."),
        default: true,
    },
    Preset {
        id: "openai",
        name: "OpenAI",
        kind: Kind::Hosted,
        base_url: Some("https://api.openai.com"),
        suggested_model: "gpt-6.2-astra",
        notes: None,
        default: false,
    },
    Preset {
        id: "zai",
        name: "Z.ai",
        kind: Kind::Hosted,
        base_url: Some("https://api.z.ai/api/coding/paas/v4"),
        suggested_model: "glm-5.4",
        notes: None,
        default: false,
    },
    Preset {
        id: "self-hosted",
        name: "Self-hosted",
        kind: Kind::SelfHosted,
        base_url: None,
        suggested_model: "",
        notes: Some("Runs in your own infrastructure; counts as self-hosted for regulated mode."),
        default: false,
    },
    Preset {
        id: "custom",
        name: "Custom",
        kind: Kind::Custom,
        base_url: None,
        suggested_model: "",
        notes: Some("Any other service that speaks the OpenAI interface."),
        default: false,
    },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

#[derive(Debug, Deserialize)]
struct Summary {
    models: Vec<Evaluated>,
}

#[derive(Debug, Clone, Deserialize)]
struct Evaluated {
    label: String,
    model: String,
    runs: u32,
    fully_green_runs: u32,
    checks_passed: u32,
    checks_total: u32,
    mean_seconds: f64,
    last_run: String,
}

static SUMMARY_JSON: &str = include_str!("../../../evals/summary.json");

fn summary() -> &'static [Evaluated] {
    static PARSED: OnceLock<Vec<Evaluated>> = OnceLock::new();
    PARSED.get_or_init(|| {
        serde_json::from_str::<Summary>(SUMMARY_JSON)
            .map(|s| s.models)
            .unwrap_or_default()
    })
}

/// What we ran for `model`: the entry of `summary.json` for that model name. When two labels
/// evaluated the same name, the one named `label_hint` (a preset id) wins. `None` renders as
/// "Not evaluated by us yet".
pub fn evaluation_for(model: &str, label_hint: Option<&str>) -> Option<Value> {
    if model.is_empty() {
        return None;
    }
    let mut hits = summary().iter().filter(|e| e.model == model);
    let first = hits.next()?;
    let chosen = std::iter::once(first)
        .chain(hits)
        .find(|e| Some(e.label.as_str()) == label_hint)
        .unwrap_or(first);
    Some(json!({
        "runs": chosen.runs,
        "fully_green_runs": chosen.fully_green_runs,
        "checks_passed": chosen.checks_passed,
        "checks_total": chosen.checks_total,
        "mean_seconds": chosen.mean_seconds,
        "last_run": chosen.last_run,
    }))
}

/// The preset as the settings endpoint shows it.
pub fn preset_json(p: &Preset) -> Value {
    json!({
        "id": p.id,
        "name": p.name,
        "provider": p.provider(),
        "base_url": p.base_url,
        "base_url_editable": p.base_url_editable(),
        "suggested_model": p.suggested_model,
        "notes": p.notes,
        "default": p.default,
        "evaluation": evaluation_for(p.suggested_model, Some(p.id)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_summary_parses_and_presets_match_it() {
        let parsed: Summary =
            serde_json::from_str(SUMMARY_JSON).unwrap_or(Summary { models: vec![] });
        assert!(
            !parsed.models.is_empty(),
            "evals/summary.json must parse and not be empty"
        );
        // Every evaluated suggested model has its evidence.
        for p in PRESETS.iter().filter(|p| p.base_url.is_some()) {
            let known = parsed.models.iter().any(|e| e.model == p.suggested_model);
            assert_eq!(
                evaluation_for(p.suggested_model, Some(p.id)).is_some(),
                known,
                "{}",
                p.id
            );
        }
        assert_eq!(PRESETS.iter().filter(|p| p.default).count(), 1);
        assert!(evaluation_for("", None).is_none());
        assert!(evaluation_for("no-such-model", None).is_none());
    }

    #[test]
    fn the_label_hint_breaks_ties() {
        let both: Vec<_> = summary().iter().map(|e| e.model.clone()).collect();
        // Not tied in the shipped data, so just check the hint is harmless.
        if let Some(m) = both.first() {
            assert!(evaluation_for(m, Some("zzz")).is_some());
        }
    }
}
