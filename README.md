<p align="center">
  <img src=".github/assets/logo.svg" width="128" alt="hoverstare logo" />
  <h1 align="center">HoverStare</h1>
  <p align="center">
    <b>AI code review that actually reads your repo — and builds PRs inside the thread.</b>
  </p>
  <p align="center">
    <i>Named after the Stephen Chow movie gag "凌空瞪" — a disembodied eyeball floating in mid-air, staring straight at your code.</i>
  </p>
  <p align="center">
    <a href="https://liuchong.org/hoverstare/"><img src="https://img.shields.io/badge/docs-GitHub%20Pages-1a7f37" alt="Website & Pages" /></a>
    <a href="docs/guide/README.md"><img src="https://img.shields.io/badge/handbook-7--Chapter%20Guide-0f5c28" alt="Handbook" /></a>
    <a href="https://github.com/liuchong/hoverstare/actions/workflows/ci.yml"><img src="https://github.com/liuchong/hoverstare/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/liuchong/hoverstare/releases"><img src="https://img.shields.io/github/v/release/liuchong/hoverstare" alt="release" /></a>
    <a href="https://crates.io/crates/hoverstare"><img src="https://img.shields.io/crates/v/hoverstare" alt="crates.io" /></a>
    <a href="https://license.pub/1pl/"><img src="https://img.shields.io/badge/license-1PL-green" alt="license 1PL" /></a>
  </p>
  <p align="center">
    <b>English</b> ·
    <a href="docs/readme/README.zh-CN.md">简体中文</a> ·
    <a href="docs/readme/README.ru.md">Русский</a> ·
    <a href="docs/readme/README.fr.md">Français</a> ·
    <a href="docs/readme/README.de.md">Deutsch</a> ·
    <a href="docs/readme/README.es.md">Español</a>
  </p>
</p>

<br/>

HoverStare is a repository-aware AI code review and conversational development agent written in Rust and shipped as a single static binary. Instead of tossing a bare diff at an LLM in one shot, HoverStare inspects your repository like a senior engineer — reading surrounding files, grepping call sites, comparing against the base branch, running parallel multi-pass voting plus an independent verifier, and tracking every finding across commits until resolved.

When teams need deeper flexibility, HoverStare also lets you mix and match **6 engines** (`builtin`, `claude`, `codex`, `agy`, `opencode`, `pi`) across **multi-provider profiles** (`[providers.*]`) via an in-process loopback protocol relay (`127.0.0.1:0`), with persistent cross-engine session handoff (`SessionHub`) and full Issue-to-PR **Develop mode**.

---

## Why HoverStare?

- 🔍 **Repo-aware, not diff-only.** Read-only investigation tools (`read_file`, `grep`, `glob`, `list_dir`, `show_base_file`, `git_log`) catch broken callers and contract mismatches hiding outside the diff.
- 🗳️ **Multi-pass voting + verifier.** Parallel passes (correctness, concurrency, security — optionally across heterogeneous `engine@provider` lanes) cluster findings by similarity, while single-vote findings must survive an independent schema-enforced verifier (`confidence >= 0.6`).
- 📌 **Precise incremental tracking.** Line numbers snap to valid diff anchors with hidden fingerprints so push-to-fix updates only review the delta and resolve fixed threads automatically.
- 🔌 **6 engines & multi-provider hot switching.** Combine built-in 4-protocol `NativeChatClient` with isolated external CLIs (`claude`, `codex`, `agy`, `opencode`, `pi`) over an ephemeral loopback relay supporting Canonical Stream IR translation and pre-first-byte failover.
- 🛠️ **Issue & PR Develop mode.** Discuss plans in issues, type `@hoverstare go` to open a PR, queue follow-up tasks, sign commits with GPG, and merge with `@hoverstare merge`.
- 🛡️ **Fail-open CI safety.** Config errors fail fast (`exit 1`); transient LLM/network faults never block CI (`exit 0` by default), external CLIs run with `env_clear()`, and fork PRs drop external execution to read-only `builtin`.

---

## How it works

```mermaid
flowchart LR
    A[PR opened / comment / CLI] --> B[Three-layer routing & config]
    B -->|builtin| C[Native 4-protocol client]
    B -->|claude / codex / agy / opencode / pi| D["Loopback Relay (127.0.0.1:0)<br/>pass-through or Stream IR + failover"]
    D --> E["Isolated CLI (env_clear + killpg timeout)"]
    C --> F[Parallel voting / Verify / Develop loop]
    E --> F
    F --> G["SessionHub (notebook.jsonl · wip patch)<br/>+ precise PR review / signed commit"]
```

---

## Quick start (2 minutes)

**1. Add `.github/workflows/hoverstare.yml`**

```yaml
name: HoverStare
on:
  pull_request:
    types: [opened, reopened, synchronize]
  issue_comment:
    types: [created]
  pull_request_review_comment:
    types: [created]

permissions:
  contents: read
  pull-requests: write
  statuses: write

concurrency:
  group: >-
    hoverstare-${{
      (github.event_name == 'issue_comment' || github.event_name == 'pull_request_review_comment')
      && !contains(github.event.comment.body, '@hoverstare')
      && format('noop-{0}', github.event.comment.id)
      || (github.event.pull_request.number || github.event.issue.number)
    }}
  cancel-in-progress: true

jobs:
  hoverstare:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: liuchong/hoverstare@v0.1.1
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          OPENAI_API_KEY: ${{ secrets.HOVERSTARE_LLM_KEY }}
          OPENAI_BASE_URL: ${{ vars.HOVERSTARE_LLM_BASE_URL }}
          HOVERSTARE_MODEL: ${{ vars.HOVERSTARE_MODEL }}
```

**2. Set your LLM credentials**

- **Anthropic**: set repository secret `ANTHROPIC_API_KEY` (default model `claude-sonnet-4-6`).
- **OpenAI-compatible / DeepSeek / Kimi / OpenRouter**: set `OPENAI_API_KEY`, `OPENAI_BASE_URL`, and `HOVERSTARE_MODEL` — or define named `[providers.*]` presets in `.github/hoverstare.toml`.

> ⚠️ Full TOML dictionary, all 9 presets, all env vars, and exit code contracts live in [Chapter 3 · Command & Config Reference](docs/guide/03-command-and-config-reference.md).

---

## Common commands

The everyday 80% command cheatsheet (full reference in [Chapter 2](docs/guide/02-common-commands.md) and [Chapter 3](docs/guide/03-command-and-config-reference.md)):

| Command | Where | What it does |
|---|---|---|
| `@hoverstare review` | PR | Force a full repository-aware re-review |
| `@hoverstare explain` | PR / review thread | Explain a finding in plain language using read-only tools |
| *Reply in finding thread* | PR inline thread | Ask follow-up questions in-thread (no `@mention` needed) |
| `@hoverstare providers` | PR / Issue | Print read-only redacted status of all configured providers |
| `@hoverstare use <target>` / `use default` | PR | Persist (`hoverstare-route` marker) or reset the thread route |
| `@hoverstare --with claude@main review` | PR / Issue | One-shot route override (leading flags `--with`, `--agent`, `--provider`) |
| `@hoverstare go` | Issue | Create branch, implement the agreed plan, push, and open a PR |
| `@hoverstare <instruction>` | PR | Queue and execute a development round on the PR branch |
| `@hoverstare queue` / `@hoverstare merge` | PR | Inspect queued tasks / squash-merge when green and queue is empty |

Common local CLI commands:

```bash
hoverstare providers                                              # Inspect provider profiles (no keys printed)
hoverstare rules check src/pipeline.rs                            # Check matched built-in language rule packs
hoverstare review --repo owner/repo --pr 123 --preview            # Zero-API-key selection & diff budget preview
hoverstare review --repo owner/repo --pr 123 --dry-run --route agy@main
hoverstare develop --task "Fix empty slice panic" --dry-run
hoverstare session export --scope pr-31 --out pr31-bundle.json
```

---

## Pluggable agents, multi-provider routing & session continuity

### Named providers & three-layer dynamic routing

Define any number of named providers in `.github/hoverstare.toml` using 9 built-in presets (`openai`, `openai-chat`, `anthropic`, `gemini`, `deepseek`, `kimi`, `openrouter`, `commandcode`, `opencode-go`) — secrets stay in environment variables referenced by `api_key_env` (Phase 1 enforces `auth = "api_key"`):

```toml
thinking = "enabled"
reasoning_effort = "medium"
set_temperature = false

[providers.cc-ds]
preset = "commandcode"
api_key_env = "HOVERSTARE_COMMANDCODE_API_KEY"

[providers.opencode-ds]
preset = "opencode-go"
api_key_env = "HOVERSTARE_OPENCODE_GO_API_KEY"

[routing]
default = "builtin@cc-ds"
fallback = ["opencode-ds"]
```

Resolution precedence from highest to lowest: **CLI flags** (`--route`/`--agent`/`--provider`) → **comment one-shot** (`--with`/`--agent`/`--provider`) → **PR marker** (`@hoverstare use`) → **ENV** (`HOVERSTARE_ROUTE`/`AGENT`/`PROVIDER`) → **TOML** (`routing.<stage>` → `routing.default`).

### Pluggable external CLI agents & loopback relay

Set `[agents] allow_exec = true` to mix `builtin`, `claude`, `codex`, `agy`, `opencode`, and `pi` freely per stage or across `routing.review_passes`. Every external child runs with `env_clear()`, isolated home/config dirs, runtime capability probing (e.g. `opencode`), disabled fast mode (`codex`), base-branch-only instruction loading, fork PR fallback (`allow_fork_external_review = false`), and `killpg` two-stage CI timeouts — connecting strictly to an ephemeral loopback relay (`127.0.0.1:0`) with single-use tokens, Canonical Stream IR cross-protocol translation, and pre-first-byte failover.

### Cross-engine sessions & failure recovery

`SessionHub` records canonical cross-engine state in `<session_dir>/<scope>/` (`notebook.jsonl`, `handoff.json`, `context-packet.md`, isolated `vendors/<tool>/`, `artifacts/wip-round-N.patch`) stamped with a 7-field `WorkerIdentity`. If CI times out or fails, uncommitted work is saved to a WIP patch, posted cleanly on the PR, and injected as `[PREVIOUS RUN STATE & LESSONS LEARNED]` when a human restarts — even after switching engines or providers. Export/import bundles across runners via `hoverstare session export|import`.

---

## Develop mode: issues & PRs as your AI IDE

### How a feature flows

1. **Issue**: mention `@hoverstare` to explore and refine a plan in comments, then `@hoverstare go` to branch, implement, push, and open a PR (`Closes #N`).
2. **Pull Request**: send `@hoverstare <instruction>` rounds (serialized queue via `<!-- hoverstare-queue:... -->`, auto-continuing up to 10 budgeted rounds). Human commits on the PR branch are synced first and never overwritten.
3. **Delivery**: `@hoverstare merge` checks green status + empty queue, squash-merges, and deletes the branch.

### Setup & brand identity

Grant `contents: write` and `issues: write` in your workflow (see `.github/workflows/hoverstare.yml`). Use a GitHub App (`app_id` / `app_private_key`) for branded `hoverstare[bot]` comments and `resolveReviewThread`, plus a collaborator PAT (`gh_pat` / `GH_PAT`) so bot pushes trigger downstream `pull_request` checks without hitting first-time actor gates. See [docs/web-ide.md](docs/web-ide.md) and [docs/deploy.md](docs/deploy.md).

### Notes & commit signing

Only collaborators can trigger `@hoverstare` write actions (fork PRs are gated). Configure `commit_identity` (`author`, `bot`, default `coauthor`), `commit_author`, and `HOVERSTARE_GPG_PRIVATE_KEY` for green **Verified** signatures. See [`docs/web-ide.md#commits-identity-and-signing`](docs/web-ide.md#commits-identity-and-signing).

---

## HoverStare in Action

Explore 5 complete step-by-step walkthroughs in [Chapter 5 · HoverStare in Action](docs/guide/05-in-action.md):

1. **Auto PR Review → In-Thread `@hoverstare explain` → Delta Fix Resolution**
2. **Multi-Provider Preconfiguration (`cc-ds` / `opencode-ds`), `@hoverstare use`, & Auto Failover**
3. **Heterogeneous Multi-Engine Voting (`builtin` + `claude` + `codex`) & Spot Checks with `agy` / `opencode` / `pi`**
4. **Browser-Only Issue → `go` → Queued Rounds → Signed `merge`**
5. **CI Timeout WIP Patch Preservation, Cross-Engine Restart Lessons & `session export/import`**

Plus 6 real engineering deep-dives in [Chapter 6 · Technical Case Studies](docs/guide/06-case-studies.md).

---

## Repository instructions

HoverStare loads repo rules strictly **from the base branch** (precedence: `hoverstare.md` / `.hoverstare.md` / `.hoverstare/*.md` / `.github/hoverstare.md` → `AGENTS.md` → `.github/copilot-instructions.md` / `CLAUDE.md` / `.cursorrules`) so PR branches cannot inject instructions.

---

## Documentation handbook

Read HoverStare like a complete technical book ([Interactive Browser Guide](https://liuchong.org/hoverstare/pages/guide.html) · [Markdown Index](docs/guide/README.md)):

| Part | Guide Chapter | Companion Technical Docs |
|---|---|---|
| Overview & 2-Min Setup | [Ch. 1 · Introduction](docs/guide/01-introduction.md) | [Architecture Design](docs/DESIGN.md) |
| 80% Daily Cheatsheet | [Ch. 2 · Common Commands](docs/guide/02-common-commands.md) | — |
| Exhaustive Dictionary | [Ch. 3 · Command & Config Reference](docs/guide/03-command-and-config-reference.md) | [Specifications](specs/0018-index.md) |
| Subsystem Internals | [Ch. 4 · Features Deep Dive](docs/guide/04-features-deep-dive.md) | [Review Pipeline](docs/pipeline.md) · [Threat Model](docs/threat-model.md) |
| End-to-End Walkthroughs | [Ch. 5 · HoverStare in Action](docs/guide/05-in-action.md) | [Web IDE Field Notes](docs/web-ide.md) |
| Real Engineering Lessons | [Ch. 6 · Technical Case Studies](docs/guide/06-case-studies.md) | — |
| Copy-Paste Recipes & Fixes | [Ch. 7 · Scenarios & Troubleshooting](docs/guide/07-scenarios-and-troubleshooting.md) | [Self-Hosted `serve`](docs/deploy.md) |

---

## FAQ

- **"model not found"?** OpenAI-compatible endpoints need an explicit `model` in env or TOML — see [Ch. 3 §3.4](docs/guide/03-command-and-config-reference.md).
- **HTTP 400 invalid temperature?** Thinking endpoints only accept default temperature — set `set_temperature = false`.
- **Yellow banner "1 workflow awaiting approval" on continue pushes?** Actions pushes count as `github-actions[bot]`; pass a collaborator PAT via `gh_pat` while keeping App identity — see [Case Study 6](docs/guide/06-case-studies.md) and [Ch. 7](docs/guide/07-scenarios-and-troubleshooting.md).
- **More troubleshooting answers?** Jump straight to the 14-row matrix in [Ch. 7 §7.2](docs/guide/07-scenarios-and-troubleshooting.md).

---

## Local development

```bash
cargo run -- review --repo owner/repo --pr 123 --preview --format json
cargo run -- review --repo owner/repo --pr 123 --dry-run
cargo test
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify-all.sh --strict
```

---

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the quality gates, commit conventions, and spec-first workflow.

---

## Star history & contributors

Auto-updated daily by [RepoScope](https://github.com/liuchong/reposcope) on the orphan `reposcope` branch.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history-dark.svg">
  <img alt="Star History" src="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history.svg">
</picture>

![Contributors](https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/contributors.svg)

---

## License

[1PL — One Public License](https://license.pub/1pl/)
