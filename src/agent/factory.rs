//! AgentFactory: resolves routes into heterogeneous Builtin or External CLI backends (spec 22).

use std::path::Path;
use std::sync::Arc;

use anyhow::bail;

use crate::agent::AgentBackend;
use crate::agent::cli_backend::CliBackend;
use crate::agent::native_client::BuiltinBackend;
use crate::config::Config;
use crate::routing::{
    EngineKind, ResolvedRoute, RouteInputs, RouteStage, RouteTarget, resolve_for_target,
    resolve_route,
};

pub struct BuiltBackend {
    pub backend: Arc<dyn AgentBackend>,
    pub route: ResolvedRoute,
    pub fork_fallback_reason: Option<String>,
}

pub struct AgentFactory;

impl AgentFactory {
    pub fn build_for_stage(
        cfg: &Config,
        stage: RouteStage,
        inputs: &RouteInputs<'_>,
        window_override: Option<u64>,
        max_rounds: u32,
        is_fork: bool,
    ) -> anyhow::Result<BuiltBackend> {
        let mut merged_inputs = inputs.clone();
        if merged_inputs.cli_route.is_none() {
            merged_inputs.cli_route = cfg.cli_route.as_deref();
        }
        if merged_inputs.cli_agent.is_none() {
            merged_inputs.cli_agent = cfg.cli_agent;
        }
        if merged_inputs.cli_provider.is_none() {
            merged_inputs.cli_provider = cfg.cli_provider.as_deref();
        }
        let env_route_owned = std::env::var("HOVERSTARE_ROUTE")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let env_agent_parsed = std::env::var("HOVERSTARE_AGENT")
            .ok()
            .and_then(|s| EngineKind::parse(&s));
        let env_provider_owned = std::env::var("HOVERSTARE_PROVIDER")
            .ok()
            .filter(|s| !s.trim().is_empty());
        if merged_inputs.env_route.is_none() {
            merged_inputs.env_route = env_route_owned.as_deref();
        }
        if merged_inputs.env_agent.is_none() {
            merged_inputs.env_agent = env_agent_parsed;
        }
        if merged_inputs.env_provider.is_none() {
            merged_inputs.env_provider = env_provider_owned.as_deref();
        }

        let route = resolve_route(cfg, stage, &merged_inputs)?;
        let is_reformat = stage == RouteStage::Reformat;
        Self::instantiate(
            cfg,
            stage,
            route,
            window_override,
            max_rounds,
            is_reformat,
            is_fork,
        )
    }

    pub fn build_for_target(
        cfg: &Config,
        target: &RouteTarget,
        fallback_names: &[String],
        window_override: Option<u64>,
        max_rounds: u32,
        is_reformat: bool,
        is_fork: bool,
    ) -> anyhow::Result<BuiltBackend> {
        let route = resolve_for_target(cfg, target, fallback_names)?;
        let stage = if is_reformat {
            RouteStage::Reformat
        } else {
            RouteStage::Review
        };
        Self::instantiate(
            cfg,
            stage,
            route,
            window_override,
            max_rounds,
            is_reformat,
            is_fork,
        )
    }

    pub fn build_review_passes(
        cfg: &Config,
        inputs: &RouteInputs<'_>,
        num_passes: u8,
        window_override: Option<u64>,
        max_rounds: u32,
        is_fork: bool,
    ) -> anyhow::Result<Vec<BuiltBackend>> {
        let env_has_engine = inputs.env_route.is_some()
            || inputs.env_agent.is_some()
            || std::env::var("HOVERSTARE_ROUTE").is_ok_and(|s| !s.trim().is_empty())
            || std::env::var("HOVERSTARE_AGENT")
                .ok()
                .is_some_and(|s| EngineKind::parse(&s).is_some());
        let has_explicit_override = inputs.cli_route.is_some()
            || inputs.cli_agent.is_some()
            || cfg.cli_route.is_some()
            || cfg.cli_agent.is_some()
            || inputs.one_shot_route.is_some()
            || inputs.one_shot_agent.is_some()
            || env_has_engine
            || inputs
                .thread_marker
                .is_some_and(|m| !m.reset && m.engine.is_some());

        if cfg.routing.review_passes.is_empty() || has_explicit_override {
            let count = usize::from(num_passes.max(1));
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                out.push(Self::build_for_stage(
                    cfg,
                    RouteStage::Review,
                    inputs,
                    window_override,
                    max_rounds,
                    is_fork,
                )?);
            }
            return Ok(out);
        }

        let default_route = Self::build_for_stage(
            cfg,
            RouteStage::Review,
            inputs,
            window_override,
            max_rounds,
            is_fork,
        )?;
        let default_provider = default_route.route.primary.profile.name.clone();
        drop(default_route);

        let mut passes = Vec::with_capacity(cfg.routing.review_passes.len());
        for raw_spec in &cfg.routing.review_passes {
            let target = RouteTarget::parse(raw_spec, &default_provider)?;
            passes.push(Self::build_for_target(
                cfg,
                &target,
                &cfg.routing.fallback,
                window_override,
                max_rounds,
                false,
                is_fork,
            )?);
        }
        Ok(passes)
    }

    fn instantiate(
        cfg: &Config,
        stage: RouteStage,
        mut route: ResolvedRoute,
        window_override: Option<u64>,
        max_rounds: u32,
        is_reformat: bool,
        is_fork: bool,
    ) -> anyhow::Result<BuiltBackend> {
        let mut fork_fallback_reason = None;
        if is_fork
            && stage == RouteStage::Review
            && route.engine.is_external()
            && !cfg.agents.allow_fork_external_review
        {
            let reason = format!(
                "fork PR blocked external CLI engine `{}` (agents.allow_fork_external_review = false); falling back to read-only builtin",
                route.engine.as_str()
            );
            tracing::warn!("{reason}");
            fork_fallback_reason = Some(reason);
            route.engine = EngineKind::Builtin;
        }

        tracing::info!(
            "resolved agent route: stage={stage:?} engine={} provider={} model={} protocol={}",
            route.engine.as_str(),
            route.primary.profile.name,
            if is_reformat {
                &route.effective_reformat_model
            } else {
                &route.effective_model
            },
            route.primary.profile.protocol.as_str()
        );

        let profiles = route.profiles();
        let backend: Arc<dyn AgentBackend> = match route.engine {
            EngineKind::Builtin => Arc::new(BuiltinBackend::from_profiles(
                cfg,
                profiles,
                window_override,
                max_rounds,
                is_reformat,
            )?),
            ext @ (EngineKind::Claude
            | EngineKind::Codex
            | EngineKind::Agy
            | EngineKind::Opencode
            | EngineKind::Pi) => {
                let binary = cfg
                    .agents
                    .binary_for(ext)
                    .ok_or_else(|| anyhow::anyhow!("no binary configured for engine {ext}"))?;
                validate_external_binary(binary, ext)?;
                Arc::new(CliBackend::new(
                    ext,
                    binary.to_string(),
                    profiles,
                    cfg.agents.agy_model.clone(),
                    cfg.agents.allow_exec,
                )?)
            }
        };

        Ok(BuiltBackend {
            backend,
            route,
            fork_fallback_reason,
        })
    }
}

pub fn validate_external_binary(binary: &str, engine: EngineKind) -> anyhow::Result<()> {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        bail!(
            "empty binary path configured for external engine `{}`",
            engine.as_str()
        );
    }
    let path = Path::new(trimmed);
    if trimmed.contains('/') || trimmed.contains('\\') {
        if path.is_file() {
            return Ok(());
        }
        bail!(
            "external agent binary for `{}` not found at {:?}",
            engine.as_str(),
            trimmed
        );
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if dir.join(trimmed).is_file() {
                return Ok(());
            }
        }
    }
    bail!(
        "external agent `{}` binary {:?} was not found in PATH",
        engine.as_str(),
        trimmed
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn factory_validation_heterogeneous_passes_and_fork_guard() {
        assert!(validate_external_binary("", EngineKind::Claude).is_err());
        assert!(validate_external_binary("/definitely/missing/bin", EngineKind::Codex).is_err());
        assert!(
            validate_external_binary("definitely-missing-path-bin-xyz", EngineKind::Agy).is_err()
        );

        let dir = tempfile::tempdir().unwrap();
        let fake_cli = dir.path().join("fake-cli");
        std::fs::write(&fake_cli, "#!/bin/sh\nexit 0\n").unwrap();

        unsafe { std::env::set_var("TEST_FACTORY_KEY", "sk-factory") };
        std::fs::create_dir_all(dir.path().join(".github")).unwrap();
        std::fs::write(
            dir.path().join(".github/hoverstare.toml"),
            format!(
                r#"
[providers.p1]
preset = "commandcode"
api_key_env = "TEST_FACTORY_KEY"

[routing]
default = "builtin@p1"
review_passes = ["builtin@p1", "claude@p1"]

[agents]
claude_bin = {:?}
allow_fork_external_review = false
"#,
                fake_cli.display().to_string()
            ),
        )
        .unwrap();
        let cfg = Config::load_from_workspace(dir.path(), false).unwrap();

        // Heterogeneous passes resolve when no explicit override is given.
        let passes =
            AgentFactory::build_review_passes(&cfg, &RouteInputs::default(), 1, None, 4, false)
                .unwrap();
        assert_eq!(passes.len(), 2);
        assert_eq!(passes[0].route.engine, EngineKind::Builtin);
        assert_eq!(passes[1].route.engine, EngineKind::Claude);

        // Fork PR downgrades external engine to read-only builtin.
        let fork_passes =
            AgentFactory::build_review_passes(&cfg, &RouteInputs::default(), 1, None, 4, true)
                .unwrap();
        assert_eq!(fork_passes[1].route.engine, EngineKind::Builtin);
        assert!(fork_passes[1].fork_fallback_reason.is_some());

        unsafe { std::env::remove_var("TEST_FACTORY_KEY") };
    }
}
