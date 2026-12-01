//! External CLI agent runner backed by LoopbackRelay, env_clear, and killpg (spec 22).

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::agent::drivers::{CliDriver, DriverOutput, DriverPrepareCtx, driver_for};
use crate::agent::{AgentBackend, AgentError, ReviewRequest, ReviewRun, TaskKind};
use crate::provider::ProviderProfile;
use crate::relay::{RelayConfig, RelayHandle};
use crate::routing::EngineKind;
use crate::sanitize::redact_secrets;
use crate::session::CiTimeBudget;

pub struct CliBackend {
    driver: Arc<dyn CliDriver>,
    binary: String,
    profiles: Vec<ProviderProfile>,
    agy_model: Option<String>,
    allow_exec: bool,
}

impl CliBackend {
    pub fn new(
        engine: EngineKind,
        binary: String,
        profiles: Vec<ProviderProfile>,
        agy_model: Option<String>,
        allow_exec: bool,
    ) -> Result<Self, AgentError> {
        if profiles.is_empty() {
            return Err(AgentError::Backend(
                "CliBackend requires at least one ProviderProfile".to_string(),
            ));
        }
        let driver = Arc::from(driver_for(engine)?);
        Ok(Self {
            driver,
            binary,
            profiles,
            agy_model,
            allow_exec,
        })
    }
}

#[async_trait::async_trait]
impl AgentBackend for CliBackend {
    async fn review(&self, req: ReviewRequest) -> Result<ReviewRun, AgentError> {
        let hard_timeout = req.budget.timeout.max(Duration::from_secs(1));
        let budget = req
            .ci_budget
            .clone()
            .unwrap_or_else(|| CiTimeBudget::from_override(hard_timeout, false));
        let soft_timeout = budget.remaining_soft().max(Duration::from_millis(500));
        let remaining_hard = budget.remaining_hard().max(soft_timeout);

        let max_api_calls = if req.budget.max_tool_calls == 0 {
            Some(8)
        } else {
            Some(req.budget.max_tool_calls.saturating_add(16))
        };

        let mut relay = RelayHandle::start(RelayConfig {
            profiles: self.profiles.clone(),
            timeout: remaining_hard,
            max_api_calls,
        })
        .await?;

        let temp_runtime = tempfile::Builder::new()
            .prefix("hoverstare-cli-")
            .tempdir()
            .map_err(|e| AgentError::Backend(format!("failed to create runtime tempdir: {e}")))?;
        let iso_home = temp_runtime.path().join("home");
        let iso_tmp = temp_runtime.path().join("tmp");
        std::fs::create_dir_all(&iso_home)
            .map_err(|e| AgentError::Backend(format!("failed to create isolated HOME: {e}")))?;
        std::fs::create_dir_all(&iso_tmp)
            .map_err(|e| AgentError::Backend(format!("failed to create isolated TMPDIR: {e}")))?;

        let workspace = req
            .workspace
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let vendor_session_dir = req
            .session_context
            .as_ref()
            .map(|s| s.vendor_session_dir.clone())
            .unwrap_or_else(|| temp_runtime.path().join("vendor"));
        std::fs::create_dir_all(&vendor_session_dir).map_err(|e| {
            AgentError::Backend(format!("failed to create vendor session dir: {e}"))
        })?;

        let relay_base = relay.base_url();
        let relay_token = relay.auth_token().to_string();
        let is_develop = req.task_kind == TaskKind::Develop;

        let invocation = self.driver.prepare(&DriverPrepareCtx {
            binary: self.binary.clone(),
            req: &req,
            relay_base_url: &relay_base,
            relay_token: &relay_token,
            workspace: &workspace,
            runtime_dir: temp_runtime.path(),
            vendor_session_dir: &vendor_session_dir,
            agy_model: self.agy_model.as_deref(),
            allow_exec: self.allow_exec,
            soft_timeout_secs: soft_timeout.as_secs().max(1),
            is_develop,
        })?;

        let mut cmd = tokio::process::Command::new(&invocation.program);
        cmd.args(&invocation.args)
            .current_dir(&workspace)
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH")
                    .unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string()),
            )
            .env("HOME", &iso_home)
            .env("TMPDIR", &iso_tmp)
            .env(
                "LANG",
                std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".to_string()),
            )
            .env("NO_PROXY", "127.0.0.1,localhost,::1")
            .env("no_proxy", "127.0.0.1,localhost,::1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if invocation.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .kill_on_drop(true);

        for (k, v) in &invocation.env {
            cmd.env(k, v);
        }

        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|e| {
            AgentError::Backend(format!(
                "failed to launch {} CLI ({:?}): {e}",
                self.driver.engine().as_str(),
                invocation.program
            ))
        })?;

        let mut guard = ProcessGroupGuard::new(child.id());

        if let Some(stdin_payload) = invocation.stdin
            && let Some(mut stdin_pipe) = child.stdin.take()
        {
            tokio::spawn(async move {
                let _ = stdin_pipe.write_all(stdin_payload.as_bytes()).await;
                let _ = stdin_pipe.shutdown().await;
            });
        }

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();

        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut pipe) = stdout_pipe {
                let _ = pipe.read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).into_owned()
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).into_owned()
        });

        let status_result: Result<std::process::ExitStatus, AgentError> = tokio::select! {
            wait_res = child.wait() => {
                wait_res.map_err(|e| AgentError::Backend(format!("waitpid failed: {e}")))
            }
            _ = tokio::time::sleep(soft_timeout) => {
                tracing::warn!(
                    engine = %self.driver.engine().as_str(),
                    soft_secs = soft_timeout.as_secs(),
                    "external CLI reached CI soft deadline; sending SIGTERM to process group"
                );
                guard.signal_term();
                let grace = remaining_hard
                    .saturating_sub(soft_timeout)
                    .max(Duration::from_millis(150));
                match tokio::time::timeout(grace, child.wait()).await {
                    Ok(_) => {
                        guard.signal_kill();
                        Err(AgentError::Timeout(remaining_hard))
                    }
                    Err(_) => {
                        tracing::error!(
                            engine = %self.driver.engine().as_str(),
                            "external CLI exceeded hard deadline; sending SIGKILL to process group"
                        );
                        guard.signal_kill();
                        let _ = child.wait().await;
                        Err(AgentError::Timeout(remaining_hard))
                    }
                }
            }
        };

        let status = match status_result {
            Ok(st) => {
                guard.defuse();
                st
            }
            Err(err) => {
                guard.signal_kill();
                guard.defuse();
                let _ = stdout_task.await;
                let _ = stderr_task.await;
                relay.shutdown();
                return Err(err);
            }
        };

        let stdout = stdout_task.await.unwrap_or_default();
        let stderr = stderr_task.await.unwrap_or_default();
        let output_file_text = invocation
            .output_file
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok());

        let snapshot = relay.snapshot();
        relay.shutdown();

        let parsed: DriverOutput =
            self.driver
                .parse_output(&stdout, &stderr, output_file_text.as_deref())?;

        if !status.success() && parsed.text.trim().is_empty() {
            let clean_err = redact_secrets(stderr.trim());
            let clean_out = redact_secrets(stdout.trim());
            let detail = if !clean_err.is_empty() {
                clean_err
            } else {
                clean_out
            };
            return Err(AgentError::Backend(format!(
                "{} CLI exited with {}: {}",
                self.driver.engine().as_str(),
                status,
                detail
            )));
        }

        let relay_budget_hit = max_api_calls.is_some_and(|cap| snapshot.calls >= cap);

        Ok(ReviewRun {
            raw_output: parsed.text,
            tool_trace: parsed.tool_trace,
            usage: snapshot.usage,
            budget_exhausted: parsed.budget_exhausted || relay_budget_hit,
            active_engine: self.driver.engine().as_str().to_string(),
            active_provider: snapshot.active_provider,
            vendor_session_id: parsed.vendor_session_id,
            vendor_session_dir: Some(invocation.vendor_session_dir),
            failover_events: snapshot.failover_events,
        })
    }
}

struct ProcessGroupGuard {
    pgid: Option<u32>,
    defused: bool,
}

impl ProcessGroupGuard {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pgid: pid,
            defused: false,
        }
    }

    fn defuse(&mut self) {
        self.defused = true;
    }

    fn signal_term(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.pgid {
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }

    fn signal_kill(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.pgid {
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if !self.defused {
            self.signal_kill();
        }
    }
}
