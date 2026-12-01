//! Three-layer dynamic routing resolution, comment overrides, and route markers (spec 20).

use std::fmt;

use anyhow::bail;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::mention::strip_code_blocks;
use crate::provider::{KeyStatus, ProviderCatalog, ProviderProfile, key_status, resolve_api_key};

pub const ROUTE_MARKER_PREFIX: &str = "<!-- hoverstare-route:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    #[default]
    Builtin,
    Claude,
    Codex,
    Agy,
    Opencode,
    Pi,
}

impl EngineKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "builtin" => Some(Self::Builtin),
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            "opencode" => Some(Self::Opencode),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
        }
    }

    pub fn is_external(self) -> bool {
        !matches!(self, Self::Builtin)
    }
}

impl fmt::Display for EngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteStage {
    Review,
    Develop,
    Explain,
    Reformat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTarget {
    pub engine: EngineKind,
    pub provider: String,
}

impl RouteTarget {
    pub fn parse(raw: &str, default_provider: &str) -> anyhow::Result<Self> {
        let s = raw.trim();
        if s.is_empty() {
            bail!("empty route target");
        }
        if let Some((left, right)) = s.split_once('@') {
            let engine = EngineKind::parse(left).ok_or_else(|| {
                anyhow::anyhow!("unknown agent engine in route {raw:?}: {left:?}")
            })?;
            let provider = if right.trim().is_empty() {
                default_provider.to_string()
            } else {
                right.trim().to_string()
            };
            Ok(Self { engine, provider })
        } else if let Some(engine) = EngineKind::parse(s) {
            Ok(Self {
                engine,
                provider: default_provider.to_string(),
            })
        } else {
            Ok(Self {
                engine: EngineKind::Builtin,
                provider: s.to_string(),
            })
        }
    }

    pub fn display(&self) -> String {
        format!("{}@{}", self.engine.as_str(), self.provider)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoutingConfigToml {
    pub default: Option<String>,
    pub fallback: Option<Vec<String>>,
    pub review: Option<String>,
    pub develop: Option<String>,
    pub explain: Option<String>,
    pub reformat: Option<String>,
    pub review_passes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct RoutingConfig {
    pub default: String,
    pub fallback: Vec<String>,
    pub review: Option<String>,
    pub develop: Option<String>,
    pub explain: Option<String>,
    pub reformat: Option<String>,
    pub review_passes: Vec<String>,
}

impl RoutingConfig {
    pub fn from_toml(toml: RoutingConfigToml, catalog: &ProviderCatalog) -> anyhow::Result<Self> {
        let default = toml
            .default
            .filter(|s| !s.trim().is_empty())
            .or_else(|| catalog.first_name().map(str::to_string))
            .unwrap_or_else(|| "default".to_string());
        let fallback = toml.fallback.unwrap_or_default();
        let review_passes = toml.review_passes.unwrap_or_default();
        if review_passes.len() > 3 {
            bail!(
                "routing.review_passes supports at most 3 passes (got {})",
                review_passes.len()
            );
        }
        Ok(Self {
            default,
            fallback,
            review: toml.review.filter(|s| !s.trim().is_empty()),
            develop: toml.develop.filter(|s| !s.trim().is_empty()),
            explain: toml.explain.filter(|s| !s.trim().is_empty()),
            reformat: toml.reformat.filter(|s| !s.trim().is_empty()),
            review_passes,
        })
    }

    pub fn stage_spec(&self, stage: RouteStage) -> &str {
        match stage {
            RouteStage::Review => self.review.as_deref().unwrap_or(&self.default),
            RouteStage::Develop => self.develop.as_deref().unwrap_or(&self.default),
            RouteStage::Explain => self.explain.as_deref().unwrap_or(&self.default),
            RouteStage::Reformat => self.reformat.as_deref().unwrap_or(&self.default),
        }
    }
}

/// Persistent PR/Issue route marker embedded in bot confirmation comments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteMarker {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<EngineKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reset: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl RouteMarker {
    pub fn render(&self) -> String {
        format!(
            "{ROUTE_MARKER_PREFIX}{} -->",
            serde_json::to_string(self).expect("route marker is serializable")
        )
    }

    pub fn parse(body: &str) -> Option<Self> {
        let start = body.rfind(ROUTE_MARKER_PREFIX)? + ROUTE_MARKER_PREFIX.len();
        let end = body[start..].find("-->")? + start;
        serde_json::from_str(body[start..end].trim()).ok()
    }

    pub fn latest_from_bodies<'a>(
        bodies: impl DoubleEndedIterator<Item = &'a str>,
    ) -> Option<Self> {
        let found = bodies.rev().find_map(Self::parse)?;
        if found.reset { None } else { Some(found) }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedCommentOverride {
    pub route: Option<String>,
    pub agent: Option<EngineKind>,
    pub provider: Option<String>,
    pub clean_tail: String,
}

/// Extract `@hoverstare` single-shot routing flags (`--with <t>`, `--agent <e>`,
/// `--provider <p>`) from the tail after `@hoverstare` (code blocks already stripped).
pub fn parse_comment_override(tail_after_mention: &str) -> ParsedCommentOverride {
    let tokens: Vec<&str> = tail_after_mention.split_whitespace().collect();
    let mut out = ParsedCommentOverride::default();
    let mut kept: Vec<&str> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if let Some(val) = tok.strip_prefix("--with=") {
            if !val.is_empty() {
                out.route = Some(val.to_string());
            }
            i += 1;
            continue;
        }
        if tok == "--with" && i + 1 < tokens.len() {
            out.route = Some(tokens[i + 1].to_string());
            i += 2;
            continue;
        }
        if let Some(val) = tok.strip_prefix("--agent=") {
            out.agent = EngineKind::parse(val);
            i += 1;
            continue;
        }
        if tok == "--agent" && i + 1 < tokens.len() {
            out.agent = EngineKind::parse(tokens[i + 1]);
            i += 2;
            continue;
        }
        if let Some(val) = tok.strip_prefix("--provider=") {
            if !val.is_empty() {
                out.provider = Some(val.to_string());
            }
            i += 1;
            continue;
        }
        if tok == "--provider" && i + 1 < tokens.len() {
            out.provider = Some(tokens[i + 1].to_string());
            i += 2;
            continue;
        }
        kept.push(tok);
        i += 1;
    }
    out.clean_tail = kept.join(" ");
    out
}

/// Helper for extracting single-shot overrides directly from a full comment body.
pub fn parse_body_override(body: &str) -> Option<ParsedCommentOverride> {
    let stripped = strip_code_blocks(body);
    let idx = stripped.find("@hoverstare")?;
    let tail = stripped[idx + "@hoverstare".len()..].trim();
    Some(parse_comment_override(tail))
}

#[derive(Debug, Clone)]
pub struct UpstreamEndpoint {
    pub profile: ProviderProfile,
    pub api_key: SecretString,
}

#[derive(Debug, Clone)]
pub struct ResolvedRoute {
    pub engine: EngineKind,
    pub primary: UpstreamEndpoint,
    pub fallbacks: Vec<UpstreamEndpoint>,
    pub effective_model: String,
    pub effective_reformat_model: String,
    pub effective_context_tokens: Option<u64>,
}

impl ResolvedRoute {
    pub fn profiles(&self) -> Vec<ProviderProfile> {
        let mut out = Vec::with_capacity(1 + self.fallbacks.len());
        out.push(self.primary.profile.clone());
        out.extend(self.fallbacks.iter().map(|fb| fb.profile.clone()));
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct RouteInputs<'a> {
    pub cli_route: Option<&'a str>,
    pub cli_agent: Option<EngineKind>,
    pub cli_provider: Option<&'a str>,
    pub one_shot_route: Option<&'a str>,
    pub one_shot_agent: Option<EngineKind>,
    pub one_shot_provider: Option<&'a str>,
    pub thread_marker: Option<&'a RouteMarker>,
    pub env_route: Option<&'a str>,
    pub env_agent: Option<EngineKind>,
    pub env_provider: Option<&'a str>,
}

fn apply_route_str(
    raw: &str,
    engine: &mut EngineKind,
    provider: &mut String,
) -> anyhow::Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if let Some((left, right)) = trimmed.split_once('@') {
        *engine = EngineKind::parse(left)
            .ok_or_else(|| anyhow::anyhow!("unknown agent engine in route {raw:?}: {left:?}"))?;
        if !right.trim().is_empty() {
            *provider = right.trim().to_string();
        }
    } else if let Some(parsed_engine) = EngineKind::parse(trimmed) {
        *engine = parsed_engine;
    } else {
        *provider = trimmed.to_string();
    }
    Ok(())
}

/// Resolve the active `engine` + `primary` profile + `fallback` chain according to
/// precedence: CLI > one-shot comment > PR/Issue RouteMarker > env > TOML stage/default.
pub fn resolve_route(
    cfg: &Config,
    stage: RouteStage,
    inputs: &RouteInputs<'_>,
) -> anyhow::Result<ResolvedRoute> {
    let base_target = RouteTarget::parse(cfg.routing.stage_spec(stage), &cfg.routing.default)?;
    let mut engine = base_target.engine;
    let mut provider = base_target.provider;

    // Layer 4: env overrides
    if let Some(raw) = inputs.env_route {
        apply_route_str(raw, &mut engine, &mut provider)?;
    }
    if let Some(e) = inputs.env_agent {
        engine = e;
    }
    if let Some(p) = inputs.env_provider.filter(|s| !s.trim().is_empty()) {
        provider = p.trim().to_string();
    }

    // Layer 3: persistent PR/Issue marker
    if let Some(marker) = inputs.thread_marker
        && !marker.reset
    {
        if let Some(e) = marker.engine {
            engine = e;
        }
        if let Some(p) = marker.provider.as_deref().filter(|s| !s.trim().is_empty()) {
            provider = p.trim().to_string();
        }
    }

    // Layer 2: one-shot comment override
    if let Some(raw) = inputs.one_shot_route {
        apply_route_str(raw, &mut engine, &mut provider)?;
    }
    if let Some(e) = inputs.one_shot_agent {
        engine = e;
    }
    if let Some(p) = inputs.one_shot_provider.filter(|s| !s.trim().is_empty()) {
        provider = p.trim().to_string();
    }

    // Layer 1: CLI flags
    if let Some(raw) = inputs.cli_route {
        apply_route_str(raw, &mut engine, &mut provider)?;
    }
    if let Some(e) = inputs.cli_agent {
        engine = e;
    }
    if let Some(p) = inputs.cli_provider.filter(|s| !s.trim().is_empty()) {
        provider = p.trim().to_string();
    }

    resolve_for_target(
        cfg,
        &RouteTarget { engine, provider },
        &cfg.routing.fallback,
    )
}

pub fn resolve_for_target(
    cfg: &Config,
    target: &RouteTarget,
    fallback_names: &[String],
) -> anyhow::Result<ResolvedRoute> {
    let profile = cfg.providers.get(&target.provider).ok_or_else(|| {
        if cfg.providers.is_empty() {
            Config::missing_llm_credentials_error()
        } else {
            let known: Vec<&str> = cfg.providers.profiles.keys().map(String::as_str).collect();
            anyhow::anyhow!(
                "unknown provider profile {:?}; configured profiles: {}",
                target.provider,
                known.join(", ")
            )
        }
    })?;
    let primary_key = resolve_api_key(profile)?;
    let primary = UpstreamEndpoint {
        profile: profile.clone(),
        api_key: primary_key,
    };

    let mut fallbacks = Vec::new();
    for fb_name in fallback_names {
        if fb_name == &profile.name {
            continue;
        }
        let Some(fb_prof) = cfg.providers.get(fb_name) else {
            tracing::warn!("ignoring unknown fallback provider {fb_name:?}");
            continue;
        };
        match resolve_api_key(fb_prof) {
            Ok(key) => fallbacks.push(UpstreamEndpoint {
                profile: fb_prof.clone(),
                api_key: key,
            }),
            Err(_) => {
                tracing::debug!(
                    "fallback provider {:?} skipped (missing env {})",
                    fb_prof.name,
                    fb_prof.api_key_env
                );
            }
        }
    }

    let effective_model = primary.profile.model.clone();
    let effective_reformat_model = primary
        .profile
        .reformat_model
        .clone()
        .unwrap_or_else(|| primary.profile.model.clone());
    let effective_context_tokens = primary.profile.context_tokens.or(cfg.context_tokens);

    Ok(ResolvedRoute {
        engine: target.engine,
        primary,
        fallbacks,
        effective_model,
        effective_reformat_model,
        effective_context_tokens,
    })
}

/// Validate that a requested `use <target>` string resolves to a valid engine
/// and declared profile name (or `default`). Never returns or logs secrets.
pub fn parse_use_target(
    raw: &str,
    catalog: &ProviderCatalog,
    fallback_provider: &str,
) -> anyhow::Result<RouteMarker> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("default") || trimmed.eq_ignore_ascii_case("reset") {
        return Ok(RouteMarker {
            engine: None,
            provider: None,
            reset: true,
        });
    }
    let parsed = RouteTarget::parse(trimmed, fallback_provider)?;
    if !catalog.is_empty() && catalog.get(&parsed.provider).is_none() {
        let known: Vec<&str> = catalog.profiles.keys().map(String::as_str).collect();
        bail!(
            "unknown provider profile {:?}; available: {}",
            parsed.provider,
            known.join(", ")
        );
    }
    let has_at = trimmed.contains('@');
    let engine_only = EngineKind::parse(trimmed).is_some()
        || trimmed
            .split_once('@')
            .is_some_and(|(_, right)| right.trim().is_empty());
    Ok(RouteMarker {
        engine: if has_at || engine_only {
            Some(parsed.engine)
        } else {
            None
        },
        provider: if engine_only {
            None
        } else {
            Some(parsed.provider)
        },
        reset: false,
    })
}

/// Render a clean, secret-free Markdown table of configured provider profiles.
pub fn render_providers_table(cfg: &Config, current_marker: Option<&RouteMarker>) -> String {
    let current = if let Some(m) = current_marker.filter(|m| !m.reset) {
        let base = RouteTarget::parse(
            cfg.routing.stage_spec(RouteStage::Develop),
            &cfg.routing.default,
        )
        .unwrap_or(RouteTarget {
            engine: EngineKind::Builtin,
            provider: cfg.routing.default.clone(),
        });
        format!(
            "{}@{}",
            m.engine.unwrap_or(base.engine).as_str(),
            m.provider.as_deref().unwrap_or(&base.provider)
        )
    } else {
        cfg.routing.default.clone()
    };

    let mut out = format!("当前默认路由：`{current}`\n");
    if !cfg.routing.fallback.is_empty() {
        out.push_str(&format!(
            "故障转移链：`{}`\n",
            cfg.routing.fallback.join("` → `")
        ));
    }
    if cfg.providers.is_empty() {
        out.push_str("\n（未预配置命名 Provider Profile，使用单环境变量默认配置。）\n");
        return out;
    }
    out.push_str("\n| Name | Protocol | Model | Auth | Key Status |\n|---|---|---|---|---|\n");
    for profile in cfg.providers.profiles.values() {
        let status: KeyStatus = key_status(profile);
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | `{}` |\n",
            profile.name,
            profile.protocol.as_str(),
            profile.model,
            profile.auth.as_str(),
            status.display()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn route_parsing_markers_precedence_and_table_render() {
        assert_eq!(EngineKind::parse("agy"), Some(EngineKind::Agy));
        assert_eq!(EngineKind::parse("opencode"), Some(EngineKind::Opencode));
        assert_eq!(EngineKind::parse("pi"), Some(EngineKind::Pi));
        assert_eq!(EngineKind::parse("unknown"), None);

        let t1 = RouteTarget::parse("codex@cc-ds", "fallback").unwrap();
        assert_eq!(t1.engine, EngineKind::Codex);
        assert_eq!(t1.provider, "cc-ds");

        let t2 = RouteTarget::parse("claude", "fallback").unwrap();
        assert_eq!(t2.engine, EngineKind::Claude);
        assert_eq!(t2.provider, "fallback");

        let marker = RouteMarker {
            engine: Some(EngineKind::Codex),
            provider: Some("opencode-ds".into()),
            reset: false,
        };
        let comment = format!("Done.\n\n{}", marker.render());
        let parsed = RouteMarker::latest_from_bodies([comment.as_str()].into_iter()).unwrap();
        assert_eq!(parsed.engine, Some(EngineKind::Codex));
        assert_eq!(parsed.provider.as_deref(), Some("opencode-ds"));

        let over = parse_body_override("Please @hoverstare --with claude@cc-ds review").unwrap();
        assert_eq!(over.route.as_deref(), Some("claude@cc-ds"));

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".github")).unwrap();
        unsafe { std::env::set_var("TEST_ROUTING_CC_KEY", "dummy-cc-value") };
        unsafe { std::env::set_var("TEST_ROUTING_OC_KEY", "dummy-oc-value") };
        std::fs::write(
            dir.path().join(".github/hoverstare.toml"),
            r#"
[providers.cc-ds]
preset = "commandcode"
api_key_env = "TEST_ROUTING_CC_KEY"

[providers.opencode-ds]
preset = "opencode-go"
api_key_env = "TEST_ROUTING_OC_KEY"

[routing]
default = "cc-ds"
fallback = ["opencode-ds"]
"#,
        )
        .unwrap();
        let cfg = Config::load_from_workspace(dir.path(), false).unwrap();
        assert!(
            parse_use_target("default", &cfg.providers, &cfg.routing.default)
                .unwrap()
                .reset
        );
        assert_eq!(
            parse_use_target("codex@opencode-ds", &cfg.providers, &cfg.routing.default)
                .unwrap()
                .engine,
            Some(EngineKind::Codex)
        );
        let resolved = resolve_route(
            &cfg,
            RouteStage::Develop,
            &RouteInputs {
                cli_route: Some("claude@opencode-ds"),
                thread_marker: Some(&marker),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(resolved.engine, EngineKind::Claude);
        assert_eq!(resolved.primary.profile.name, "opencode-ds");
        let table = render_providers_table(&cfg, Some(&marker));
        assert!(table.contains("opencode-ds"));
        assert!(table.contains("cc-ds"));
        unsafe {
            std::env::remove_var("TEST_ROUTING_CC_KEY");
            std::env::remove_var("TEST_ROUTING_OC_KEY");
        }
    }
}
