<p align="center">
  <img src="../../.github/assets/logo.svg" width="128" alt="hoverstare logo" />
  <h1 align="center">HoverStare</h1>
  <p align="center">
    <b>KI-Code-Review, das wirklich das ganze Repository liest — und PRs direkt im Thread baut.</b>
  </p>
  <p align="center">
    <i>Benannt nach dem Stephen-Chow-Gag „凌空瞪“ — ein schwebendes Auge mit scharfem Blick auf Ihren Code.</i>
  </p>
  <p align="center">
    <a href="https://liuchong.org/hoverstare/"><img src="https://img.shields.io/badge/docs-GitHub%20Pages-1a7f37" alt="Website & Pages" /></a>
    <a href="../../docs/guide/README.md"><img src="https://img.shields.io/badge/handbook-7--Chapter%20Guide-0f5c28" alt="Handbook" /></a>
    <a href="https://github.com/liuchong/hoverstare/actions/workflows/ci.yml"><img src="https://github.com/liuchong/hoverstare/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/liuchong/hoverstare/releases"><img src="https://img.shields.io/github/v/release/liuchong/hoverstare" alt="release" /></a>
    <a href="https://crates.io/crates/hoverstare"><img src="https://img.shields.io/crates/v/hoverstare" alt="crates.io" /></a>
    <a href="https://license.pub/1pl/"><img src="https://img.shields.io/badge/license-1PL-green" alt="license 1PL" /></a>
  </p>
  <p align="center">
    <a href="../../README.md">English</a> ·
    <a href="README.zh-CN.md">简体中文</a> ·
    <a href="README.ru.md">Русский</a> ·
    <a href="README.fr.md">Français</a> ·
    <b>Deutsch</b> ·
    <a href="README.es.md">Español</a>
  </p>
</p>

<br/>

HoverStare ist ein in Rust geschriebener, als einzelne statische Binärdatei ausgelieferter KI-Code-Review- und Entwicklungs-Agent für GitHub. Statt nur einen nackten Diff zu prüfen, liest HoverStare mit Nur-Lese-Werkzeugen den Kontext im Repository, lässt mehrere Prüfpässe inklusive unabhängigem Verifier abstimmen und verfolgt offene Befunde per Fingerabdruck über Pushes hinweg bis zur Behebung.

---

## Warum HoverStare?

- 🔍 **Repository-Kontext statt reinem Diff.** `read_file`, `grep`, `glob`, `list_dir`, `show_base_file` und `git_log` prüfen Aufrufer außerhalb des Diffs.
- 🗳️ **Multi-Pass-Abstimmung + Verifier.** Parallele Linsen clustern Befunde; Einzelstimmen müssen einen schema-geprüften Verifier bestehen (`confidence >= 0.6`).
- 📌 **Präzises inkrementelles Tracking.** Zeilenanker werden validiert; folgende Pushes prüfen nur das Delta und lösen behobene Threads auf.
- 🔌 **6 Engines & Multi-Provider-Umschaltung.** Kombinieren Sie `builtin`, `claude`, `codex`, `agy`, `opencode` und `pi` über ein lokales Loopback-Relay (`127.0.0.1:0`) mit Stream-IR-Übersetzung und Failover.
- 🛠️ **Issue-zu-PR-Entwicklungsmodus.** In Issues planen, mit `@hoverstare go` eine PR eröffnen, Aufgaben einreihen, GPG-signieren und per `@hoverstare merge` abschließen.
- 🛡️ **Fail-open-CI-Sicherheit.** Konfigurationsfehler brechen sofort ab (`exit 1`), LLM-/Netzwerkfehler blockieren keine CI (`exit 0`), externe CLIs laufen unter `env_clear()`.

---

## Funktionsweise

```mermaid
flowchart LR
    A[PR / Kommentar / CLI] --> B[Dreischichtiges Routing]
    B -->|builtin| C[Nativer 4-Protokoll-Client]
    B -->|claude / codex / agy / opencode / pi| D["Loopback-Relay (127.0.0.1:0)<br/>Pass-through / Stream-IR + Failover"]
    D --> E["Isolierte CLI (env_clear + killpg-Timeout)"]
    C --> F[Abstimmung / Verifier / Dev-Schleife]
    E --> F
    F --> G["SessionHub (notebook.jsonl · wip-Patch)<br/>+ Inline-Review / signierter Commit"]
```

---

## Schnellstart (2 Minuten)

**1. `.github/workflows/hoverstare.yml` anlegen**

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

**2. LLM-Schlüssel hinterlegen**: `ANTHROPIC_API_KEY` oder `OPENAI_API_KEY` + `OPENAI_BASE_URL` + `HOVERSTARE_MODEL`, oder benannte `[providers.*]` in `.github/hoverstare.toml` (Details in [Kapitel 3](../../docs/guide/03-command-and-config-reference.md)).

---

## Häufige Befehle

| Befehl | Ort | Wirkung |
|---|---|---|
| `@hoverstare review` | PR | Vollständiges Re-Review erzwingen |
| `@hoverstare explain` | PR / Thread | Befund verständlich erklären |
| *Antwort im Befund-Thread* | PR-Thread | Rückfrage ohne `@hoverstare`-Präfix |
| `@hoverstare providers` | PR / Issue | Redigierte Provider-Statustabelle anzeigen |
| `@hoverstare use <target>` / `use default` | PR | Thread-Route speichern oder zurücksetzen |
| `@hoverstare --with claude@main review` | PR / Issue | Einmalige Routen-Überschreibung |
| `@hoverstare go` | Issue | Branch anlegen und PR zum Plan eröffnen |
| `@hoverstare <Aufgabe>` | PR | Entwicklungsrunde in PR-Warteschlange einreihen |
| `@hoverstare queue` / `@hoverstare merge` | PR | Warteschlange prüfen / Squash-Merge ausführen |

```bash
hoverstare providers
hoverstare rules check src/pipeline.rs
hoverstare review --repo owner/repo --pr 123 --preview
hoverstare review --repo owner/repo --pr 123 --dry-run --route agy@main
hoverstare session export --scope pr-31 --out pr31-bundle.json
```

---

## Austauschbare Engines, Multi-Provider-Routing & Session-Kontinuität

### Benannte Provider und dreischichtiges Routing

9 eingebaute Presets (`openai`, `openai-chat`, `anthropic`, `gemini`, `deepseek`, `kimi`, `openrouter`, `commandcode`, `opencode-go`) definieren `[providers.*]` ohne Klartextschlüssel (`auth = "api_key"` in Phase 1). Rangfolge: CLI → `--with` → PR-Marker → ENV → TOML.

```toml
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

### Externe CLI-Agents & Loopback-Relay

Bei `[agents] allow_exec = true` laufen `claude`, `codex`, `agy`, `opencode` und `pi` mit `env_clear()`, isolierten Profilen, Capability-Probing, Fork-PR-Schutz und `killpg`-Timeouts gegen das lokale `127.0.0.1:0`-Relay.

### Engine-übergreifende Sessions & Wiederaufnahme

`SessionHub` speichert `notebook.jsonl`, `handoff.json`, `context-packet.md`, `vendors/` und `artifacts/wip-round-N.patch`. Bei Fehlern werden WIP-Patch und Lessons Learned für Neustarts gesichert; `hoverstare session export|import` portiert Sessions.

---

## Develop-Modus: Issues & PRs als KI-IDE

### Ablauf einer Funktion

Planung im Issue mit `@hoverstare`, Übergabe per `@hoverstare go`, serialisierte `@hoverstare <Aufgabe>`-Runden (bis zu 10 selbstfortsetzende Runden) und Abschluss per `@hoverstare merge`.

### Einrichtung & Bot-Identität

`contents: write` und `issues: write` vergeben; `app_id`/`app_private_key` liefert `hoverstare[bot]`, `gh_pat` ermöglicht CI-Trigger nach Bot-Pushes. Siehe [docs/web-ide.md](../../docs/web-ide.md) und [docs/deploy.md](../../docs/deploy.md).

### Hinweise & GPG-Signatur

Nur Projektmitarbeiter können Aktionen auslösen. Konfigurieren Sie `commit_identity`, `commit_author` und `HOVERSTARE_GPG_PRIVATE_KEY` für grüne **Verified**-Commits.

---

## HoverStare in Action

Fünf komplette End-to-End-Übungen finden Sie in [Kapitel 5 · HoverStare in Action](../../docs/guide/05-in-action.md) sowie sechs Technik-Fallstudien in [Kapitel 6](../../docs/guide/06-case-studies.md).

---

## Repository-Anweisungen

Anweisungen (`hoverstare.md` / `.hoverstare/*.md` → `AGENTS.md` → `CLAUDE.md` / `.cursorrules`) werden ausschließlich **vom Base-Branch** gelesen, um Prompt-Injection aus PRs auszuschließen.

---

## Vollständiges Handbuch

Das 7-teilige Handbuch ([Interaktive Pages-Ansicht](https://liuchong.org/hoverstare/pages/guide.html) · [Inhaltsverzeichnis](../../docs/guide/README.md)): [Kap. 1](../../docs/guide/01-introduction.md) · [Kap. 2](../../docs/guide/02-common-commands.md) · [Kap. 3](../../docs/guide/03-command-and-config-reference.md) · [Kap. 4](../../docs/guide/04-features-deep-dive.md) · [Kap. 5](../../docs/guide/05-in-action.md) · [Kap. 6](../../docs/guide/06-case-studies.md) · [Kap. 7](../../docs/guide/07-scenarios-and-troubleshooting.md). Weiteres: [Pipeline](../../docs/pipeline.md) · [Serve](../../docs/deploy.md) · [Threat Model](../../docs/threat-model.md).

---

## FAQ

- **`model not found`?** Bei OpenAI-kompatiblen APIs muss ein Modell angegeben werden.
- **400 invalid temperature?** `set_temperature = false` setzen.
- **`1 workflow awaiting approval`?** Mitarbeiter-PAT in `gh_pat` hinterlegen; siehe [Kapitel 7](../../docs/guide/07-scenarios-and-troubleshooting.md).

---

## Lokale Entwicklung

```bash
cargo run -- review --repo owner/repo --pr 123 --preview --format json
cargo run -- review --repo owner/repo --pr 123 --dry-run
cargo test
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify-all.sh --strict
```

---

## Mitwirken

Details zu Qualitätsgates, Commit-Stil und Spec-First-Prozess stehen in [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

---

## Star-Verlauf & Mitwirkende

Täglich aktualisiert durch [RepoScope](https://github.com/liuchong/reposcope) auf dem Branch `reposcope`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history-dark.svg">
  <img alt="Star History" src="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history.svg">
</picture>

![Contributors](https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/contributors.svg)

---

## Lizenz

[1PL — One Public License](https://license.pub/1pl/)
