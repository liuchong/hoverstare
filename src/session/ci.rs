//! GitHub CI runtime awareness and two-stage soft/hard time budgets (spec 23).

use std::time::{Duration, Instant};

use crate::config::RuntimeMode;

#[derive(Debug, Clone)]
pub struct CiTimeBudget {
    pub is_ci: bool,
    pub started_at: Instant,
    pub total_timeout: Duration,
    pub soft_timeout: Duration,
    pub hard_timeout: Duration,
}

impl CiTimeBudget {
    pub fn new(total_timeout: Duration, mode: RuntimeMode) -> Self {
        Self::from_override(total_timeout, mode.is_ci())
    }

    pub fn from_override(total_timeout: Duration, is_ci: bool) -> Self {
        let clamped = total_timeout.max(Duration::from_secs(1));
        let soft_millis = ((clamped.as_millis() as f64) * 0.80).round() as u64;
        let soft_timeout = Duration::from_millis(soft_millis.max(500)).min(clamped);
        Self {
            is_ci,
            started_at: Instant::now(),
            total_timeout: clamped,
            soft_timeout,
            hard_timeout: clamped,
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn remaining_soft(&self) -> Duration {
        self.soft_timeout.saturating_sub(self.elapsed())
    }

    pub fn remaining_hard(&self) -> Duration {
        self.hard_timeout.saturating_sub(self.elapsed())
    }

    pub fn past_soft_deadline(&self) -> bool {
        self.elapsed() >= self.soft_timeout
    }

    pub fn past_hard_deadline(&self) -> bool {
        self.elapsed() >= self.hard_timeout
    }

    pub fn soft_secs(&self) -> u64 {
        self.soft_timeout.as_secs().max(1)
    }

    pub fn hard_secs(&self) -> u64 {
        self.hard_timeout.as_secs().max(1)
    }

    pub fn render_ci_prelude(&self, is_develop: bool) -> String {
        if !self.is_ci {
            return String::new();
        }
        let task_note = if is_develop {
            "Work in small verifiable slices. Do NOT run git commit/push/checkout or start long-lived servers/daemons or wait for interactive input. When approaching the soft deadline, stop editing cleanly and return your current status."
        } else {
            "This is a bounded single-round review pass. Focus on high-signal inspection, do not spawn unbounded scans or daemons, and emit your final JSON response well before the soft deadline."
        };
        format!(
            "[CI RUNTIME ENVIRONMENT]\n\
You are running inside an ephemeral GitHub Actions CI runner (not an interactive developer workstation).\n\
Time budget for this single invocation: soft wrap-up deadline at {}s, hard termination at {}s.\n\
{task_note}\n",
            self.soft_secs(),
            self.hard_secs()
        )
    }
}
