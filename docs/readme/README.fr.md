<p align="center">
  <img src="../../.github/assets/logo.svg" width="128" alt="hoverstare logo" />
  <h1 align="center">HoverStare</h1>
  <p align="center">
    <b>Une revue de code IA qui lit vraiment votre dépôt — et développe dans la PR.</b>
  </p>
  <p align="center">
    <i>Inspiré du gag « 凌空瞪 » de Stephen Chow : un œil flottant qui scrute chaque ligne.</i>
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
    <b>Français</b> ·
    <a href="README.de.md">Deutsch</a> ·
    <a href="README.es.md">Español</a>
  </p>
</p>

<br/>

HoverStare est un agent de revue de code et de développement conversationnel pour GitHub écrit en Rust, distribué sous forme d'un binaire statique unique. Au lieu d'envoyer un diff brut en une seule passe, il inspecte le dépôt en lecture seule, croise les votes de plusieurs passes avec un vérificateur dédié et suit chaque anomalie par empreinte cachée jusqu'à sa résolution.

---

## Pourquoi HoverStare ?

- 🔍 **Conscience complète du dépôt.** Les outils en lecture seule (`read_file`, `grep`, `glob`, `list_dir`, `show_base_file`, `git_log`) vérifient les appelants hors diff avant tout verdict.
- 🗳️ **Vote multi-passes + vérificateur.** Plusieurs axes parallèles votent par similarité ; les découvertes isolées passent un vérificateur sous schéma strict (`confidence >= 0.6`).
- 📌 **Ancrage précis & suivi incrémental.** Les lignes s'alignent sur le diff réel ; les correctifs suivants n'analysent que le delta et clôturent les fils résolus.
- 🔌 **6 moteurs & bascule multi-fournisseurs.** Combinez `builtin`, `claude`, `codex`, `agy`, `opencode` et `pi` via un relais loopback local (`127.0.0.1:0`) avec traduction Canonical Stream IR et basculement automatique.
- 🛠️ **Mode Développement Issue → PR.** Planifiez dans une issue, lancez `@hoverstare go`, empilez des tâches en file d'attente, signez en GPG et fusionnez avec `@hoverstare merge`.
- 🛡️ **Sécurité CI fail-open.** Les erreurs de configuration échouent vite (`exit 1`), les pannes réseau LLM ne bloquent pas la CI (`exit 0`), les CLI externes utilisent `env_clear()`.

---

## Comment ça fonctionne

```mermaid
flowchart LR
    A[PR / Commentaire / CLI] --> B[Routage à trois couches]
    B -->|builtin| C[Client natif 4 protocoles]
    B -->|claude / codex / agy / opencode / pi| D["Relais Loopback (127.0.0.1:0)<br/>pass-through ou Stream IR + failover"]
    D --> E["CLI isolée (env_clear + timeout killpg)"]
    C --> F[Vote / Vérificateur / Boucle dev]
    E --> F
    F --> G["SessionHub (notebook.jsonl · patch wip)<br/>+ revue ciblée / commit signé"]
```

---

## Démarrage rapide (2 minutes)

**1. Ajoutez `.github/workflows/hoverstare.yml`**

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
      - uses: liuchong/hoverstare@v0.1.2
        env:
          GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}
          OPENAI_API_KEY: ${{ secrets.HOVERSTARE_LLM_KEY }}
          OPENAI_BASE_URL: ${{ vars.HOVERSTARE_LLM_BASE_URL }}
          HOVERSTARE_MODEL: ${{ vars.HOVERSTARE_MODEL }}
```

**2. Configurez vos clés LLM** : `ANTHROPIC_API_KEY` ou `OPENAI_API_KEY` + `OPENAI_BASE_URL` + `HOVERSTARE_MODEL`, ou définissez des profils `[providers.*]` dans `.github/hoverstare.toml` (voir [Chapitre 3](../../docs/guide/03-command-and-config-reference.md)).

---

## Commandes courantes

| Commande | Contexte | Effet |
|---|---|---|
| `@hoverstare review` | PR | Forcer une révision complète |
| `@hoverstare explain` | PR / fil | Expliquer clairement une alerte |
| *Réponse dans le fil* | Fil de revue | Continuer la discussion sans mention `@hoverstare` |
| `@hoverstare providers` | PR / Issue | Afficher le tableau assaini des fournisseurs |
| `@hoverstare use <target>` / `use default` | PR | Mémoriser ou réinitialiser la route du thread |
| `@hoverstare --with claude@main review` | PR / Issue | Surcharge ponctuelle (`--with`, `--agent`, `--provider`) |
| `@hoverstare go` | Issue | Créer la branche et ouvrir la PR du plan |
| `@hoverstare <tâche>` | PR | Mettre en file une tâche de développement |
| `@hoverstare queue` / `@hoverstare merge` | PR | Voir la file / fusionner en squash lorsque vert |

```bash
hoverstare providers
hoverstare rules check src/pipeline.rs
hoverstare review --repo owner/repo --pr 123 --preview
hoverstare review --repo owner/repo --pr 123 --dry-run --route agy@main
hoverstare session export --scope pr-31 --out pr31-bundle.json
```

---

## Moteurs enfichables, routage multi-fournisseurs et continuité de session

### Fournisseurs nommés et routage dynamique à trois couches

9 préréglages intégrés (`openai`, `openai-chat`, `anthropic`, `gemini`, `deepseek`, `kimi`, `openrouter`, `commandcode`, `opencode-go`) permettent de configurer `[providers.*]` sans clé en clair (`auth = "api_key"` en phase 1). Priorité : CLI → `--with` → marqueur PR → ENV → TOML.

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

### CLI externes isolées et relais loopback

Avec `[agents] allow_exec = true`, `claude`, `codex`, `agy`, `opencode` et `pi` s'exécutent via `env_clear()`, répertoires isolés, détection de capacités CLI, repli sur `builtin` pour les forks, et timeouts `killpg` derrière le relais local `127.0.0.1:0` à jeton unique.

### Sessions multi-moteurs et reprise sur incident

`SessionHub` conserve `notebook.jsonl`, `handoff.json`, `context-packet.md`, `vendors/` et `artifacts/wip-round-N.patch` avec identité à 7 champs. En cas d'échec ou timeout, un patch WIP et des leçons sont injectés au tour suivant ; `hoverstare session export|import` transfère le contexte entre machines.

---

## Mode Développement : Issues et PR comme IDE IA

### Cycle d'une fonctionnalité

Discutez dans une Issue avec `@hoverstare`, lancez `@hoverstare go` pour ouvrir la PR, puis pilotez par commentaires mis en file d'attente (jusqu'à 10 tours auto-poursuivis) avant `@hoverstare merge`.

### Configuration et identité de marque

Accordez `contents: write` et `issues: write`. Passez `app_id`/`app_private_key` pour publier en `hoverstare[bot]` et `gh_pat` pour que les pushs déclenchent la CI. Voir [docs/web-ide.md](../../docs/web-ide.md) et [docs/deploy.md](../../docs/deploy.md).

### Notes et signature GPG

Seuls les collaborateurs exécutent les commandes. Configurez `commit_identity`, `commit_author` et `HOVERSTARE_GPG_PRIVATE_KEY` pour obtenir le badge **Verified**.

---

## HoverStare in Action

Cinq scénarios complets pas à pas sont détaillés dans le [Chapitre 5 · HoverStare in Action](../../docs/guide/05-in-action.md) et six études de cas d'ingénierie dans le [Chapitre 6](../../docs/guide/06-case-studies.md).

---

## Instructions du dépôt

Les règles (`hoverstare.md` / `.hoverstare/*.md` → `AGENTS.md` → `CLAUDE.md` / `.cursorrules`) sont lues uniquement **depuis la branche de base** afin d'empêcher toute injection depuis une PR.

---

## Manuel complet

Consultez le livre complet ([Pages interactives](https://liuchong.org/hoverstare/pages/guide.html) · [Sommaire](../../docs/guide/README.md)) : [Ch. 1](../../docs/guide/01-introduction.md) · [Ch. 2](../../docs/guide/02-common-commands.md) · [Ch. 3](../../docs/guide/03-command-and-config-reference.md) · [Ch. 4](../../docs/guide/04-features-deep-dive.md) · [Ch. 5](../../docs/guide/05-in-action.md) · [Ch. 6](../../docs/guide/06-case-studies.md) · [Ch. 7](../../docs/guide/07-scenarios-and-troubleshooting.md). Annexes : [Pipeline](../../docs/pipeline.md) · [Serve](../../docs/deploy.md) · [Threat Model](../../docs/threat-model.md).

---

## FAQ

- **`model not found` ?** Définissez un modèle pour les API compatibles OpenAI.
- **Erreur 400 `temperature` ?** Ajoutez `set_temperature = false`.
- **Bannière `1 workflow awaiting approval` ?** Configurez un PAT collaborateur dans `gh_pat` ; voir [Chapitre 7](../../docs/guide/07-scenarios-and-troubleshooting.md).

---

## Développement local

```bash
cargo run -- review --repo owner/repo --pr 123 --preview --format json
cargo run -- review --repo owner/repo --pr 123 --dry-run
cargo test
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify-all.sh --strict
```

---

## Contribuer

Voir [`CONTRIBUTING.md`](../../CONTRIBUTING.md) pour les règles de commit, portes de qualité et approche spec-first.

---

## Historique d'étoiles et contributeurs

Mis à jour quotidiennement par [RepoScope](https://github.com/liuchong/reposcope) sur la branche `reposcope`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history-dark.svg">
  <img alt="Star History" src="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history.svg">
</picture>

![Contributors](https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/contributors.svg)

---

## Licence

[1PL — One Public License](https://license.pub/1pl/)
