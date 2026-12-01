//! Named provider profiles, built-in presets, and key resolution (spec 20).

use std::collections::BTreeMap;

use anyhow::{Context as _, bail};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::agent::{ReasoningEffort, ReasoningOptions, ThinkingMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProtocolKind {
    OpenaiChat,
    OpenaiResponses,
    Anthropic,
    Gemini,
}

impl ProtocolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenaiChat => "openai-chat",
            Self::OpenaiResponses => "openai-responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    pub fn default_auth_header(self) -> AuthHeaderStyle {
        match self {
            Self::OpenaiChat | Self::OpenaiResponses => AuthHeaderStyle::Bearer,
            Self::Anthropic => AuthHeaderStyle::XApiKey,
            Self::Gemini => AuthHeaderStyle::XGoogApiKey,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    ApiKey,
    Subscription,
}

impl AuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::Subscription => "subscription",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthHeaderStyle {
    Bearer,
    XApiKey,
    XGoogApiKey,
}

impl AuthHeaderStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bearer => "bearer",
            Self::XApiKey => "x-api-key",
            Self::XGoogApiKey => "x-goog-api-key",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderPreset {
    Openai,
    OpenaiChat,
    Anthropic,
    Gemini,
    Deepseek,
    Kimi,
    Openrouter,
    Commandcode,
    OpencodeGo,
}

#[derive(Debug, Clone, Copy)]
pub struct PresetDefaults {
    pub protocol: ProtocolKind,
    pub base_url: &'static str,
    pub auth_header: AuthHeaderStyle,
    pub api_key_env: &'static str,
    pub default_model: Option<&'static str>,
    pub set_temperature: bool,
    pub context_tokens: u64,
}

impl ProviderPreset {
    pub fn defaults(self) -> PresetDefaults {
        match self {
            Self::Openai => PresetDefaults {
                protocol: ProtocolKind::OpenaiResponses,
                base_url: "https://api.openai.com/v1",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "OPENAI_API_KEY",
                default_model: Some("gpt-5"),
                set_temperature: true,
                context_tokens: 200_000,
            },
            Self::OpenaiChat => PresetDefaults {
                protocol: ProtocolKind::OpenaiChat,
                base_url: "https://api.openai.com/v1",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "OPENAI_API_KEY",
                default_model: Some("gpt-4.1"),
                set_temperature: true,
                context_tokens: 128_000,
            },
            Self::Anthropic => PresetDefaults {
                protocol: ProtocolKind::Anthropic,
                base_url: "https://api.anthropic.com",
                auth_header: AuthHeaderStyle::XApiKey,
                api_key_env: "ANTHROPIC_API_KEY",
                default_model: Some("claude-sonnet-4-6"),
                set_temperature: true,
                context_tokens: 200_000,
            },
            Self::Gemini => PresetDefaults {
                protocol: ProtocolKind::Gemini,
                base_url: "https://generativelanguage.googleapis.com",
                auth_header: AuthHeaderStyle::XGoogApiKey,
                api_key_env: "GEMINI_API_KEY",
                default_model: Some("gemini-2.5-pro"),
                set_temperature: true,
                context_tokens: 1_000_000,
            },
            Self::Deepseek => PresetDefaults {
                protocol: ProtocolKind::OpenaiChat,
                base_url: "https://api.deepseek.com",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "DEEPSEEK_API_KEY",
                default_model: Some("deepseek-flash"),
                set_temperature: true,
                context_tokens: 1_000_000,
            },
            Self::Kimi => PresetDefaults {
                protocol: ProtocolKind::OpenaiChat,
                base_url: "https://api.kimi.com/coding/v1",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "KIMI_API_KEY",
                default_model: Some("kimi-for-coding"),
                set_temperature: false,
                context_tokens: 256_000,
            },
            Self::Openrouter => PresetDefaults {
                protocol: ProtocolKind::OpenaiChat,
                base_url: "https://openrouter.ai/api/v1",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "OPENROUTER_API_KEY",
                default_model: None,
                set_temperature: true,
                context_tokens: 200_000,
            },
            Self::Commandcode => PresetDefaults {
                protocol: ProtocolKind::OpenaiChat,
                base_url: "https://api.commandcode.ai/provider/v1",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "HOVERSTARE_COMMANDCODE_API_KEY",
                default_model: Some("deepseek/deepseek-v4.1-flash"),
                set_temperature: false,
                context_tokens: 1_000_000,
            },
            Self::OpencodeGo => PresetDefaults {
                protocol: ProtocolKind::OpenaiChat,
                base_url: "https://opencode.ai/inference/go/v1",
                auth_header: AuthHeaderStyle::Bearer,
                api_key_env: "HOVERSTARE_OPENCODE_GO_API_KEY",
                default_model: Some("deepseek-v4.1-flash"),
                set_temperature: false,
                context_tokens: 1_000_000,
            },
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderProfileToml {
    pub preset: Option<ProviderPreset>,
    pub protocol: Option<ProtocolKind>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub auth: Option<AuthMode>,
    pub auth_header: Option<AuthHeaderStyle>,
    pub model: Option<String>,
    pub reformat_model: Option<String>,
    pub context_tokens: Option<u64>,
    pub set_temperature: Option<bool>,
    pub thinking: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderProfile {
    pub name: String,
    pub preset: Option<ProviderPreset>,
    pub protocol: ProtocolKind,
    pub base_url: String,
    pub api_key_env: String,
    pub auth: AuthMode,
    pub auth_header: AuthHeaderStyle,
    pub model: String,
    pub reformat_model: Option<String>,
    pub context_tokens: Option<u64>,
    pub set_temperature: bool,
    pub reasoning: ReasoningOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStatus {
    Ready,
    MissingEnv(String),
}

impl KeyStatus {
    pub fn display(&self) -> String {
        match self {
            Self::Ready => "ready".to_string(),
            Self::MissingEnv(env) => format!("missing:{env}"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProviderCatalog {
    pub profiles: BTreeMap<String, ProviderProfile>,
}

impl ProviderCatalog {
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&ProviderProfile> {
        self.profiles.get(name)
    }

    pub fn first_name(&self) -> Option<&str> {
        self.profiles.keys().next().map(String::as_str)
    }

    pub fn build(
        raw: BTreeMap<String, ProviderProfileToml>,
        default_model: &str,
        default_reformat_model: &str,
        default_context_tokens: Option<u64>,
        default_set_temperature: bool,
        default_reasoning: ReasoningOptions,
    ) -> anyhow::Result<Self> {
        let mut profiles = BTreeMap::new();
        for (name, spec) in raw {
            let trimmed = name.trim();
            if trimmed.is_empty()
                || !trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                bail!(
                    "invalid provider profile name {name:?}: use ASCII letters, digits, '-' or '_'"
                );
            }
            let auth = spec.auth.unwrap_or_default();
            if auth == AuthMode::Subscription {
                bail!(
                    "provider {trimmed:?} configures auth = \"subscription\", which is planned for Phase 2 and not enabled in this build; use auth = \"api_key\""
                );
            }
            let preset_defaults = spec.preset.map(|p| p.defaults());
            let protocol = spec
                .protocol
                .or(preset_defaults.map(|d| d.protocol))
                .with_context(|| format!("provider {trimmed:?} must set `protocol` or `preset`"))?;
            let base_url = spec
                .base_url
                .or_else(|| preset_defaults.map(|d| d.base_url.to_string()))
                .with_context(|| format!("provider {trimmed:?} must set `base_url` or `preset`"))?;
            let base_url = base_url.trim().trim_end_matches('/').to_string();
            if base_url.is_empty() {
                bail!("provider {trimmed:?} has an empty base_url");
            }
            let api_key_env = spec
                .api_key_env
                .or_else(|| preset_defaults.map(|d| d.api_key_env.to_string()))
                .with_context(|| {
                    format!("provider {trimmed:?} must set `api_key_env` or `preset`")
                })?;
            if api_key_env.trim().is_empty() {
                bail!("provider {trimmed:?} has an empty api_key_env");
            }
            let auth_header = spec
                .auth_header
                .or(preset_defaults.map(|d| d.auth_header))
                .unwrap_or_else(|| protocol.default_auth_header());
            let has_own_model =
                spec.model.is_some() || preset_defaults.and_then(|d| d.default_model).is_some();
            let model = spec
                .model
                .or_else(|| preset_defaults.and_then(|d| d.default_model.map(str::to_string)))
                .unwrap_or_else(|| default_model.to_string());
            if model.trim().is_empty() {
                bail!("provider {trimmed:?} resolved an empty model name");
            }
            let reformat_model = Some(spec.reformat_model.unwrap_or_else(|| {
                if has_own_model || default_reformat_model.trim().is_empty() {
                    model.clone()
                } else {
                    default_reformat_model.to_string()
                }
            }));
            let context_tokens = spec
                .context_tokens
                .or_else(|| preset_defaults.map(|d| d.context_tokens))
                .or(default_context_tokens);
            if let Some(tokens) = context_tokens
                && tokens < 4096
            {
                bail!("provider {trimmed:?} context_tokens must be >= 4096 (got {tokens})");
            }
            let set_temperature = spec
                .set_temperature
                .or_else(|| preset_defaults.map(|d| d.set_temperature))
                .unwrap_or(default_set_temperature);

            let thinking = match spec.thinking {
                Some(raw_t) => Some(ThinkingMode::parse(&raw_t).with_context(|| {
                    format!("provider {trimmed:?} invalid thinking mode: {raw_t:?}")
                })?),
                None => default_reasoning.thinking,
            };
            let effort = match spec.reasoning_effort {
                Some(raw_e) => Some(ReasoningEffort::parse(&raw_e).with_context(|| {
                    format!("provider {trimmed:?} invalid reasoning_effort: {raw_e:?}")
                })?),
                None => default_reasoning.effort,
            };

            profiles.insert(
                trimmed.to_string(),
                ProviderProfile {
                    name: trimmed.to_string(),
                    preset: spec.preset,
                    protocol,
                    base_url,
                    api_key_env: api_key_env.trim().to_string(),
                    auth,
                    auth_header,
                    model,
                    reformat_model,
                    context_tokens,
                    set_temperature,
                    reasoning: ReasoningOptions { thinking, effort },
                },
            );
        }
        Ok(Self { profiles })
    }

    /// Synthesize a single `default` profile from legacy environment variables
    /// (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`).
    pub fn synthesize_from_env<F>(
        get_env: F,
        model: &str,
        reformat_model: &str,
        context_tokens: Option<u64>,
        set_temperature: bool,
        reasoning: ReasoningOptions,
    ) -> Option<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |k: &str| get_env(k).filter(|v| !v.trim().is_empty());
        let profile = if non_empty("OPENAI_API_KEY").is_some() {
            let base_url = non_empty("OPENAI_BASE_URL")
                .unwrap_or_else(|| "https://api.openai.com/v1".to_string())
                .trim_end_matches('/')
                .to_string();
            ProviderProfile {
                name: "default".to_string(),
                preset: None,
                protocol: ProtocolKind::OpenaiChat,
                base_url,
                api_key_env: "OPENAI_API_KEY".to_string(),
                auth: AuthMode::ApiKey,
                auth_header: AuthHeaderStyle::Bearer,
                model: model.to_string(),
                reformat_model: Some(reformat_model.to_string()),
                context_tokens,
                set_temperature,
                reasoning,
            }
        } else if non_empty("ANTHROPIC_API_KEY").is_some() {
            let base_url = non_empty("ANTHROPIC_BASE_URL")
                .unwrap_or_else(|| "https://api.anthropic.com".to_string())
                .trim_end_matches('/')
                .to_string();
            ProviderProfile {
                name: "default".to_string(),
                preset: Some(ProviderPreset::Anthropic),
                protocol: ProtocolKind::Anthropic,
                base_url,
                api_key_env: "ANTHROPIC_API_KEY".to_string(),
                auth: AuthMode::ApiKey,
                auth_header: AuthHeaderStyle::XApiKey,
                model: model.to_string(),
                reformat_model: Some(reformat_model.to_string()),
                context_tokens,
                set_temperature,
                reasoning,
            }
        } else if non_empty("GEMINI_API_KEY").is_some() {
            let base_url = non_empty("GOOGLE_GEMINI_BASE_URL")
                .unwrap_or_else(|| "https://generativelanguage.googleapis.com".to_string())
                .trim_end_matches('/')
                .to_string();
            ProviderProfile {
                name: "default".to_string(),
                preset: Some(ProviderPreset::Gemini),
                protocol: ProtocolKind::Gemini,
                base_url,
                api_key_env: "GEMINI_API_KEY".to_string(),
                auth: AuthMode::ApiKey,
                auth_header: AuthHeaderStyle::XGoogApiKey,
                model: model.to_string(),
                reformat_model: Some(reformat_model.to_string()),
                context_tokens,
                set_temperature,
                reasoning,
            }
        } else {
            return None;
        };
        let mut profiles = BTreeMap::new();
        profiles.insert("default".to_string(), profile);
        Some(Self { profiles })
    }
}

pub fn resolve_api_key(profile: &ProviderProfile) -> anyhow::Result<SecretString> {
    resolve_api_key_with(profile, |k| std::env::var(k).ok())
}

pub fn resolve_api_key_with<F>(
    profile: &ProviderProfile,
    get_env: F,
) -> anyhow::Result<SecretString>
where
    F: Fn(&str) -> Option<String>,
{
    match get_env(&profile.api_key_env) {
        Some(val) if !val.trim().is_empty() => Ok(SecretString::from(val)),
        _ => bail!(
            "missing API key for provider {:?}: environment variable {} is not set",
            profile.name,
            profile.api_key_env
        ),
    }
}

pub fn key_status(profile: &ProviderProfile) -> KeyStatus {
    key_status_with(profile, |k| std::env::var(k).ok())
}

pub fn key_status_with<F>(profile: &ProviderProfile, get_env: F) -> KeyStatus
where
    F: Fn(&str) -> Option<String>,
{
    match get_env(&profile.api_key_env) {
        Some(val) if !val.trim().is_empty() => KeyStatus::Ready,
        _ => KeyStatus::MissingEnv(profile.api_key_env.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_auth_styles_and_key_resolution() {
        for preset in [
            ProviderPreset::Openai,
            ProviderPreset::OpenaiChat,
            ProviderPreset::Anthropic,
            ProviderPreset::Gemini,
            ProviderPreset::Deepseek,
            ProviderPreset::Kimi,
            ProviderPreset::Openrouter,
            ProviderPreset::Commandcode,
            ProviderPreset::OpencodeGo,
        ] {
            let d = preset.defaults();
            assert!(!d.base_url.is_empty());
            assert!(!d.api_key_env.is_empty());
        }

        assert_eq!(ProtocolKind::OpenaiResponses.as_str(), "openai-responses");
        assert_eq!(AuthHeaderStyle::XApiKey.as_str(), "x-api-key");
        assert_eq!(AuthHeaderStyle::XGoogApiKey.as_str(), "x-goog-api-key");

        let mut raw = BTreeMap::new();
        raw.insert(
            "bad-sub".into(),
            ProviderProfileToml {
                preset: Some(ProviderPreset::Openai),
                protocol: None,
                base_url: None,
                api_key_env: None,
                auth: Some(AuthMode::Subscription),
                auth_header: None,
                model: None,
                reformat_model: None,
                context_tokens: None,
                set_temperature: None,
                thinking: None,
                reasoning_effort: None,
            },
        );
        let err = ProviderCatalog::build(raw, "m", "rm", None, true, ReasoningOptions::default())
            .unwrap_err();
        assert!(err.to_string().contains("subscription"));

        let legacy = ProviderCatalog::synthesize_from_env(
            |k| {
                if k == "GEMINI_API_KEY" {
                    Some("gk".into())
                } else {
                    None
                }
            },
            "gemini-2.5-pro",
            "gemini-2.5-flash",
            Some(1_000_000),
            true,
            ReasoningOptions::default(),
        )
        .unwrap();
        let prof = legacy.get("default").unwrap();
        assert_eq!(prof.protocol, ProtocolKind::Gemini);
        assert_eq!(
            key_status_with(prof, |_| Some("gk".into())),
            KeyStatus::Ready
        );
        assert!(resolve_api_key_with(prof, |_| None).is_err());

        // Preset with its own model falls back reformat_model to its own model,
        // not an unrelated top-level default_reformat_model.
        let mut raw_reformat = BTreeMap::new();
        raw_reformat.insert(
            "cc".into(),
            ProviderProfileToml {
                preset: Some(ProviderPreset::Commandcode),
                protocol: None,
                base_url: None,
                api_key_env: None,
                auth: None,
                auth_header: None,
                model: None,
                reformat_model: None,
                context_tokens: None,
                set_temperature: None,
                thinking: None,
                reasoning_effort: None,
            },
        );
        raw_reformat.insert(
            "custom_no_model".into(),
            ProviderProfileToml {
                preset: None,
                protocol: Some(ProtocolKind::OpenaiChat),
                base_url: Some("https://api.example.com/v1".into()),
                api_key_env: Some("TEST_KEY".into()),
                auth: None,
                auth_header: None,
                model: None,
                reformat_model: None,
                context_tokens: None,
                set_temperature: None,
                thinking: None,
                reasoning_effort: None,
            },
        );
        let cat_reformat = ProviderCatalog::build(
            raw_reformat,
            "claude-sonnet-4-6",
            "claude-haiku-4-5",
            None,
            true,
            ReasoningOptions::default(),
        )
        .unwrap();
        assert_eq!(
            cat_reformat.get("cc").unwrap().reformat_model.as_deref(),
            Some("deepseek/deepseek-v4.1-flash")
        );
        assert_eq!(
            cat_reformat
                .get("custom_no_model")
                .unwrap()
                .reformat_model
                .as_deref(),
            Some("claude-haiku-4-5")
        );
    }
}
