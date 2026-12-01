//! CLI definition and entry-point logic (spec 01)

use clap::{Args, Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use crate::{config, devagent, develop, event, i18n, mention, orchestrator};

#[derive(Parser)]
#[command(
    name = "hoverstare",
    version,
    about = "Repo-aware AI code review bot",
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// debug logging
    #[arg(short, long, global = true)]
    pub verbose: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// Review a PR (main GitHub Actions entry point)
    Review(ReviewArgs),
    /// Handle an @hoverstare comment (M6)
    Mention,
    /// Develop on a task with the agent (spec 11; local mode)
    Develop(DevelopArgs),
    /// Run as a webhook service (optional self-hosted, spec 10)
    Serve(ServeArgs),
    /// Inspect the built-in language rule packs (read-only, spec 15 §5)
    Rules(RulesArgs),
    /// Inspect configured providers and active routing (read-only, no secrets, spec 20)
    Providers,
    /// Export or import persistent cross-engine session bundles (spec 23)
    Session(SessionArgs),
    /// Show help and exit (works without LLM credentials, issue #6)
    Help,
}

#[derive(Args)]
pub struct SessionArgs {
    #[command(subcommand)]
    pub cmd: SessionCommand,
}

#[derive(Subcommand)]
pub enum SessionCommand {
    /// Export a session scope to a redacted bundle file
    Export {
        #[arg(long)]
        scope: String,
        #[arg(long)]
        out: std::path::PathBuf,
        #[arg(long)]
        session_dir: Option<std::path::PathBuf>,
    },
    /// Import a session bundle into a session scope
    Import {
        #[arg(long)]
        scope: String,
        #[arg(long = "in")]
        input: std::path::PathBuf,
        #[arg(long)]
        session_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Args)]
pub struct RulesArgs {
    #[command(subcommand)]
    pub cmd: RulesCommand,
}

#[derive(Subcommand)]
pub enum RulesCommand {
    /// List the built-in language rule packs
    List,
    /// Show which packs a path resolves to
    Check(RulesCheckArgs),
}

#[derive(Args)]
pub struct RulesCheckArgs {
    /// Repository-relative path, e.g. src/main.rs
    pub path: String,
}

#[derive(Args)]
pub struct DevelopArgs {
    /// Local mode: the development task in natural language (no GitHub events)
    #[arg(long)]
    pub task: Option<String>,

    /// Local mode: do not commit; print what would change instead
    #[arg(long)]
    pub dry_run: bool,

    /// Local mode: target repo (owner/name) for issue/PR flows
    #[arg(long)]
    pub repo: Option<String>,

    /// Local mode: run the issue flow for this issue number
    #[arg(long)]
    pub issue: Option<u64>,

    /// Local mode: run the PR flow for this PR number
    #[arg(long)]
    pub pr: Option<u64>,

    /// Local mode: instruction text (issue discuss / PR dev round)
    #[arg(long)]
    pub instruction: Option<String>,

    /// Local mode: implement the agreed plan (issue flow)
    #[arg(long)]
    pub go: bool,

    /// Local mode: merge the PR (PR flow)
    #[arg(long)]
    pub merge: bool,

    /// Override route target (`engine@provider`, `engine`, or `provider`)
    #[arg(long)]
    pub route: Option<String>,

    /// Override agent engine (`builtin`, `claude`, `codex`, `agy`, `opencode`, `pi`)
    #[arg(long)]
    pub agent: Option<String>,

    /// Override named provider profile
    #[arg(long)]
    pub provider: Option<String>,
}

#[derive(Args)]
pub struct ServeArgs {
    /// Listen port (can also be overridden by the PORT env var)
    #[arg(long)]
    pub port: Option<u16>,

    /// Persistent session root directory for webhook jobs
    #[arg(long)]
    pub session_dir: Option<std::path::PathBuf>,
}

#[derive(Args)]
pub struct ReviewArgs {
    /// Override the PR number from the event (for local debugging)
    #[arg(long)]
    pub pr: Option<u64>,

    /// Override the repository (owner/repo, for local debugging)
    #[arg(long)]
    pub repo: Option<String>,

    /// Run the full analysis without publishing; print the review JSON to stdout
    #[arg(long)]
    pub dry_run: bool,

    /// Report what would be reviewed and exit without calling the model
    /// (spec 14 §3)
    #[arg(long)]
    pub preview: bool,

    /// Output format (spec 16 §1): human (default), json, sarif. A structured
    /// format claims stdout; logs stay on stderr.
    #[arg(long, value_enum, default_value = "human")]
    pub format: crate::output::OutputFormat,

    /// Write the structured document to this workspace-relative path instead of
    /// stdout (spec 16 §5).
    #[arg(long)]
    pub output: Option<String>,

    /// Override route target (`engine@provider`, `engine`, or `provider`)
    #[arg(long)]
    pub route: Option<String>,

    /// Override agent engine (`builtin`, `claude`, `codex`, `agy`, `opencode`, `pi`)
    #[arg(long)]
    pub agent: Option<String>,

    /// Override named provider profile
    #[arg(long)]
    pub provider: Option<String>,
}

impl Default for ReviewArgs {
    /// The no-flag form used by internal callers (mention commands, serve mode).
    fn default() -> Self {
        ReviewArgs {
            pr: None,
            repo: None,
            dry_run: false,
            preview: false,
            format: crate::output::OutputFormat::Human,
            output: None,
            route: None,
            agent: None,
            provider: None,
        }
    }
}

/// One log line per terminal outcome (shared by the run and the preview).
fn log_review_outcome(outcome: &orchestrator::Outcome) {
    use orchestrator::Outcome::*;
    match outcome {
        Skipped(reason) => tracing::info!("skipped: {reason}"),
        Published {
            inline_comments,
            terminal,
        } => tracing::info!(
            "✅ review published ({inline_comments} inline comments, coverage {})",
            terminal.as_str()
        ),
        Previewed {
            units,
            excluded,
            truncated,
        } => tracing::info!(
            "✅ preview: {units} unit(s) would be reviewed ({excluded} excluded, {truncated} truncated), no model calls"
        ),
        DryRun => tracing::info!("✅ dry-run complete (not published)"),
        AnalysisFailed(reason) => {
            // fail-open: analysis failure does not block CI (spec 01)
            tracing::warn!("analysis failed (fail-open, exit 0): {reason}");
        }
    }
}

/// Config errors are problems the user must fix immediately -> exit 1 (spec 01)
/// CLI main entry point (shared by the hoverstare and bugbot alias binaries)
pub async fn run() {
    let args = Cli::parse();

    let filter = if args.verbose {
        "hoverstare=debug"
    } else {
        "hoverstare=info"
    };
    // Logs go to stderr so that stdout stays a clean, pipeable channel: the
    // preview prints its selection there, and spec 16's structured output will
    // too (a log line mixed into a JSON document is not a document).
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| filter.into()))
        .with_target(false)
        .without_time()
        .with_writer(std::io::stderr)
        .init();

    let code = match args.command {
        Command::Review(review) => run_review(review).await,
        Command::Mention => run_mention().await,
        Command::Develop(develop_args) => run_develop(develop_args).await,
        Command::Serve(serve_args) => run_serve(serve_args).await,
        Command::Rules(rules) => run_rules(rules),
        Command::Providers => run_providers(),
        Command::Session(session_args) => run_session(session_args),
        Command::Help => run_help(),
    };
    std::process::exit(code);
}

fn load_config() -> Result<config::Config, i32> {
    config::Config::load().map_err(|e| {
        tracing::error!("config error: {e:#}");
        1
    })
}

/// Print localized help to stdout without loading config (issue #6)
/// `hoverstare rules list|check` (spec 15 §5): read-only, no model credentials,
/// no platform calls. It answers "which checkpoints would apply to this file",
/// which is the same question the run asks, through the same resolver.
fn run_rules(args: RulesArgs) -> i32 {
    let cfg = match config::Config::load_read_only() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("config error: {e:#}");
            return 1;
        }
    };
    let t = i18n::T::new(cfg.language);
    match args.cmd {
        RulesCommand::List => {
            let packs: Vec<&crate::rules::RulePack> = crate::rules::packs().collect();
            println!("{}", t.rules_list_heading(packs.len()));
            for pack in packs {
                let scope = if pack.scope.is_empty() {
                    "(fallback)".to_string()
                } else {
                    pack.scope.join(" ")
                };
                println!(
                    "- {} v{} [{}] {}",
                    pack.id, pack.version, pack.language, scope
                );
            }
            0
        }
        RulesCommand::Check(check) => {
            let head = read_head(&cfg.workspace, &check.path);
            let hits = crate::rules::resolve(&check.path, head.as_deref(), cfg.max_rule_packs);
            println!("{}", t.rules_check_heading(&check.path));
            for hit in hits {
                let Some(pack) = crate::rules::packs().find(|p| p.id == hit.pack_id) else {
                    continue;
                };
                let note = if hit.sniffed {
                    t.rules_sniff_note()
                } else {
                    ""
                };
                println!(
                    "- {} v{} [{}] matched {}{note}",
                    pack.id, pack.version, pack.language, hit.matched_pattern
                );
            }
            0
        }
    }
}

/// Read the beginning of a workspace file for the ambiguity sniff. Bounded, and
/// contained to the workspace: a diagnostic command must not become a file-read
/// primitive for arbitrary paths.
fn read_head(workspace: &std::path::Path, path: &str) -> Option<String> {
    let candidate = workspace.join(path);
    let base = lexical_normalize(workspace);
    let resolved = lexical_normalize(&candidate);
    if !resolved.starts_with(&base) {
        return None;
    }
    let bytes = std::fs::read(&resolved).ok()?;
    let limit = bytes.len().min(4096);
    Some(String::from_utf8_lossy(&bytes[..limit]).into_owned())
}

fn lexical_normalize(path: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn run_providers() -> i32 {
    let cfg = match config::Config::load_read_only() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("config error: {e:#}");
            return 1;
        }
    };
    println!("{}", crate::routing::render_providers_table(&cfg, None));
    0
}

fn run_session(args: SessionArgs) -> i32 {
    match args.cmd {
        SessionCommand::Export {
            scope,
            out,
            session_dir,
        } => match crate::session::SessionHub::open(session_dir.as_deref(), &scope)
            .and_then(|hub| hub.export_to(&out))
        {
            Ok(()) => {
                tracing::info!("exported session `{scope}` to {}", out.display());
                0
            }
            Err(e) => {
                tracing::error!("session export failed: {e:#}");
                1
            }
        },
        SessionCommand::Import {
            scope,
            input,
            session_dir,
        } => {
            match crate::session::SessionHub::import_from(session_dir.as_deref(), &scope, &input) {
                Ok(_) => {
                    tracing::info!("imported session `{scope}` from {}", input.display());
                    0
                }
                Err(e) => {
                    tracing::error!("session import failed: {e:#}");
                    1
                }
            }
        }
    }
}

fn apply_cli_route(
    cfg: &mut config::Config,
    route: &Option<String>,
    agent: &Option<String>,
    provider: &Option<String>,
) -> Result<(), i32> {
    if let Some(raw_agent) = agent.as_deref() {
        let Some(parsed) = crate::routing::EngineKind::parse(raw_agent) else {
            tracing::error!("config error: unknown --agent engine {raw_agent:?}");
            return Err(1);
        };
        cfg.cli_agent = Some(parsed);
    }
    if let Some(r) = route.as_ref().filter(|s| !s.trim().is_empty()) {
        cfg.cli_route = Some(r.clone());
    }
    if let Some(p) = provider.as_ref().filter(|s| !s.trim().is_empty()) {
        cfg.cli_provider = Some(p.clone());
    }
    if cfg.context_tokens.is_none()
        && let Ok(resolved) = crate::routing::resolve_route(
            cfg,
            crate::routing::RouteStage::Review,
            &crate::routing::RouteInputs {
                cli_route: cfg.cli_route.as_deref(),
                cli_agent: cfg.cli_agent,
                cli_provider: cfg.cli_provider.as_deref(),
                ..Default::default()
            },
        )
        && let Some(tokens) = resolved.effective_context_tokens
    {
        cfg.max_diff_kb = cfg.effective_max_diff_kb(Some(tokens));
    }
    Ok(())
}

fn run_help() -> i32 {
    let lang = i18n::Lang::resolve(std::env::var("HOVERSTARE_LANGUAGE").ok().as_deref(), None);
    println!("{}", i18n::T::new(lang).help_text());
    0
}

async fn run_review(args: ReviewArgs) -> i32 {
    // A preview never calls the model, so it loads config without requiring
    // model credentials (spec 14 §3): "what would be reviewed" must be askable
    // in an environment that has no key yet.
    let mut cfg = match if args.preview {
        config::Config::load_read_only()
    } else {
        config::Config::load()
    } {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("config error: {e:#}");
            return 1;
        }
    };
    if let Err(code) = apply_cli_route(&mut cfg, &args.route, &args.agent, &args.provider) {
        return code;
    }
    if args.preview {
        return match orchestrator::preview(
            &cfg,
            &args,
            args.format == crate::output::OutputFormat::Json,
        )
        .await
        {
            Ok(outcome) => {
                log_review_outcome(&outcome);
                0
            }
            Err(e) => {
                tracing::error!("{e:#}");
                1
            }
        };
    }
    match orchestrator::run_review(&cfg, &args, false).await {
        Ok(outcome) => {
            log_review_outcome(&outcome);
            0
        }
        Err(e) => {
            tracing::error!("{e:#}");
            1
        }
    }
}

async fn run_develop(args: DevelopArgs) -> i32 {
    let mut cfg = match load_config() {
        Ok(c) => c,
        Err(code) => return code,
    };
    if let Err(code) = apply_cli_route(&mut cfg, &args.route, &args.agent, &args.provider) {
        return code;
    }
    // M11 local mode: run a task in the current workspace, no GitHub events.
    if let Some(task) = args.task {
        let built = match crate::agent::factory::AgentFactory::build_for_stage(
            &cfg,
            crate::routing::RouteStage::Develop,
            &crate::routing::RouteInputs::default(),
            None,
            0,
            false,
        ) {
            Ok(b) => b,
            Err(e) => {
                tracing::error!("{e:#}");
                return 1;
            }
        };
        let timeout = std::time::Duration::from_secs(
            cfg.timeout_secs.max(develop::DEFAULT_TIMEOUT.as_secs()),
        );
        let ci_budget = crate::session::CiTimeBudget::new(timeout, cfg.runtime.mode);
        let hub =
            crate::session::SessionHub::open(cfg.runtime.session_dir.as_deref(), "local-dev").ok();
        let (session_context, session_round) = if let Some(h) = &hub {
            let handoff = h.load_handoff().unwrap_or_default();
            let next_round = handoff.next_round();
            let identity = crate::session::WorkerIdentity::new(
                built.route.engine,
                &built.route.effective_model,
                "default",
                built.route.effective_context_tokens,
                "local-dev",
                format!("{}-local-r{next_round}", built.route.engine.as_str()),
                h.notebook_path().display().to_string(),
                &built.route.primary.profile.name,
                built.route.primary.profile.protocol,
                h.vendor_dir(built.route.engine).display().to_string(),
                cfg.workspace.display().to_string(),
            );
            let round = h
                .register_run_start(built.route.engine, &identity, "local-develop")
                .unwrap_or(next_round);
            let packet = h
                .build_context_packet(
                    built.route.engine,
                    &identity,
                    built.route.effective_context_tokens,
                )
                .unwrap_or_default();
            (
                Some(crate::agent::SessionRunContext {
                    scope: h.scope().to_string(),
                    session_dir: h.dir().to_path_buf(),
                    vendor_session_dir: h.vendor_dir(built.route.engine),
                    context_packet_path: h.context_packet_path(),
                    context_packet: packet,
                    identity,
                    round,
                    previous_failure: handoff.last_failure,
                }),
                round,
            )
        } else {
            (None, 1)
        };
        let budget = cfg.max_tool_calls.max(develop::DEFAULT_BUDGET_CALLS);
        let engine = built.route.engine;
        let provider = built.route.primary.profile.name.clone();
        return match develop::run_with_options(
            develop::DevelopRequest {
                workspace: &cfg.workspace,
                task: &task,
                commit_hint: &task,
                dry_run: args.dry_run,
                backend: built.backend.as_ref(),
                model: &built.route.effective_model,
                temperature: cfg.temp(0.0),
                budget_calls: budget,
                // Local `--task` mode has no trigger: fall back to the bot identity.
                commit_identity: crate::git::resolve_commit_identity(
                    cfg.commit_identity,
                    None,
                    cfg.commit_author.as_deref(),
                ),
            },
            develop::DevelopRunOptions {
                base_ref: None,
                ci_budget: Some(ci_budget),
                session_context,
                engine,
                provider: provider.clone(),
            },
        )
        .await
        {
            Ok(outcome) => {
                if let Some(h) = &hub {
                    let _ = h.record_round_success(
                        session_round,
                        engine,
                        &outcome.active_provider,
                        outcome.vendor_session_id.as_deref().unwrap_or(""),
                        "local develop completed",
                    );
                }
                println!("{}", outcome.summary);
                if let Some(sha) = outcome.commit {
                    tracing::info!("✅ committed: {}", &sha[..sha.len().min(10)]);
                }
                0
            }
            Err(e) => {
                if let Some(h) = &hub {
                    let _ = h.record_round_failure(&crate::session::FailureRecord {
                        round: session_round,
                        kind: crate::session::FailureKind::Internal,
                        engine,
                        provider,
                        summary: format!("{e:#}"),
                        raw_error: format!("{e:#}"),
                        changed_files: Vec::new(),
                        wip_patch_path: None,
                        avoid_repeating: vec![
                            "Inspect artifacts/last-error.txt before retrying.".to_string(),
                        ],
                        suggested_restart: "hoverstare develop --task ...".to_string(),
                    });
                }
                tracing::error!("develop failed: {e:#}");
                1
            }
        };
    }
    // Event/local-flag mode: issue & PR flows (spec 11)
    let ev = match resolve_dev_event(&args) {
        Ok(Some(ev)) => ev,
        Ok(None) => {
            tracing::info!(
                "develop: no trigger (not a dev event; pass --task/--issue/--pr for local mode)"
            );
            return 0;
        }
        Err(e) => {
            tracing::error!("develop: bad event: {e:#}");
            return 1;
        }
    };
    match devagent::run_event(&cfg, &ev).await {
        Ok(msg) => {
            tracing::info!("develop: {msg}");
            0
        }
        Err(e) => {
            tracing::error!("develop failed: {e:#}");
            1
        }
    }
}

/// Build the dev trigger from CLI flags, or fall back to GITHUB_EVENT_PATH.
fn resolve_dev_event(args: &DevelopArgs) -> anyhow::Result<Option<event::DevEvent>> {
    let owner_flag = || "OWNER".to_string();
    if let Some(n) = args.issue {
        let repo = args
            .repo
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--issue requires --repo owner/name"))?;
        let body = if args.go {
            "@hoverstare go".to_string()
        } else {
            format!(
                "@hoverstare {}",
                args.instruction.clone().unwrap_or_default()
            )
        };
        return Ok(Some(event::DevEvent {
            repo,
            number: n,
            is_pr: false,
            kind: event::DevKind::IssueComment,
            title: None,
            body,
            comment_id: None,
            author_association: owner_flag(),
            in_reply_to: None,
            author: "local".into(),
        }));
    }
    if let Some(n) = args.pr {
        let repo = args
            .repo
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--pr requires --repo owner/name"))?;
        let body = if args.merge {
            "@hoverstare merge".to_string()
        } else {
            format!(
                "@hoverstare {}",
                args.instruction
                    .clone()
                    .unwrap_or_else(|| "continue".to_string())
            )
        };
        return Ok(Some(event::DevEvent {
            repo,
            number: n,
            is_pr: true,
            kind: event::DevKind::IssueComment,
            title: None,
            body,
            comment_id: None,
            author_association: owner_flag(),
            in_reply_to: None,
            author: "local".into(),
        }));
    }
    event::resolve_dev_event()
}

async fn run_serve(args: ServeArgs) -> i32 {
    let port = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .or(args.port)
        .unwrap_or(8080);
    match crate::serve::run_with_session_dir(port, args.session_dir).await {
        Ok(()) => 0,
        Err(e) => {
            tracing::error!("serve failed to start: {e:#}");
            1
        }
    }
}

async fn run_mention() -> i32 {
    let cfg = match load_config() {
        Ok(c) => c,
        Err(code) => return code,
    };
    match mention::run_mention(&cfg).await {
        Ok(outcome) => {
            use orchestrator::Outcome::*;
            match outcome {
                Skipped(reason) => tracing::info!("skipped: {reason}"),
                _ => tracing::info!("✅ mention handled"),
            }
            0
        }
        Err(e) => {
            // mention command failures are also fail-open (spec 09 follows the same contract)
            tracing::warn!("mention handling failed (fail-open, exit 0): {e:#}");
            0
        }
    }
}
