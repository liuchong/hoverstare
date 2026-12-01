<p align="center">
  <img src="../../.github/assets/logo.svg" width="128" alt="hoverstare logo" />
  <h1 align="center">HoverStare</h1>
  <p align="center">
    <b>AI-ревью кода, которое действительно читает репозиторий — и разрабатывает прямо в ветке PR.</b>
  </p>
  <p align="center">
    <i>Название вдохновлено гэгом Стивена Чоу — пристальным взглядом парящего глаза над вашим кодом.</i>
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
    <b>Русский</b> ·
    <a href="README.fr.md">Français</a> ·
    <a href="README.de.md">Deutsch</a> ·
    <a href="README.es.md">Español</a>
  </p>
</p>

<br/>

HoverStare — агент ревью кода и диалоговой разработки для GitHub, написанный на Rust и поставляемый одним статическим бинарным файлом. Вместо однократной передачи голого diff он изучает репозиторий инструментами только для чтения, проводит параллельное голосование с независимым верификатором и отслеживает замечания по отпечаткам до полного исправления.

---

## Почему HoverStare?

- 🔍 **Контекст репозитория.** Инструменты `read_file`, `grep`, `glob`, `list_dir`, `show_base_file`, `git_log` проверяют вызовы и контракты за пределами diff.
- 🗳️ **Многопроходное голосование + верификатор.** Параллельные проходы объединяются по сходству, а одиночные замечания проверяются верификатором со схемой JSON (`confidence >= 0.6`).
- 📌 **Точные инкрементальные комментарии.** Строки привязываются к якорям diff, а исправленные ветки автоматически закрываются или отмечаются подтверждением.
- 🔌 **6 движков и переключение провайдеров.** Свободно сочетайте `builtin`, `claude`, `codex`, `agy`, `opencode`, `pi` через встроенный Loopback Relay (`127.0.0.1:0`) и пресеты `[providers.*]`.
- 🛠️ **Режим разработки Issue → PR.** Обсуждение в Issue, `@hoverstare go`, очередь задач в PR, GPG-подпись и `@hoverstare merge`.
- 🛡️ **Отказоустойчивость по умолчанию.** Ошибки конфигурации завершаются сразу (`exit 1`), сетевые сбои LLM не ломают CI (`exit 0`), внешние CLI изолируются через `env_clear()`.

---

## Как это работает

```mermaid
flowchart LR
    A[PR / Комментарий / CLI] --> B[Трёхуровневая маршрутизация]
    B -->|builtin| C[Встроенный клиент 4 протоколов]
    B -->|claude / codex / agy / opencode / pi| D["Loopback Relay (127.0.0.1:0)<br/>pass-through или IR + failover"]
    D --> E["Изолированный CLI (env_clear + killpg)"]
    C --> F[Голосование / Верификатор / Цикл разработки]
    E --> F
    F --> G["SessionHub (notebook.jsonl · wip patch)<br/>+ инкрементальное ревью / подпись"]
```

---

## Быстрый старт (2 минуты)

**1. Добавьте `.github/workflows/hoverstare.yml`**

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

**2. Укажите ключ LLM**: `ANTHROPIC_API_KEY` или `OPENAI_API_KEY` + `OPENAI_BASE_URL` + `HOVERSTARE_MODEL`, либо настройте `[providers.*]` в `.github/hoverstare.toml` (подробный словарь в [главе 3](../../docs/guide/03-command-and-config-reference.md)).

---

## Частые команды

| Команда | Где | Назначение |
|---|---|---|
| `@hoverstare review` | PR | Принудительное полное ревью |
| `@hoverstare explain` | PR / ветка ревью | Понятное объяснение замечания |
| *Ответ в ветке замечания* | PR inline thread | Продолжение обсуждения без `@hoverstare` |
| `@hoverstare providers` | PR / Issue | Таблица статусов провайдеров без секретов |
| `@hoverstare use <target>` / `use default` | PR | Закрепить или сбросить маршрут ветки |
| `@hoverstare --with claude@main review` | PR / Issue | Одноразовое переопределение маршрута |
| `@hoverstare go` | Issue | Создать ветку и открыть PR по плану |
| `@hoverstare <задача>` | PR | Поставить задачу разработки в очередь PR |
| `@hoverstare queue` / `@hoverstare merge` | PR | Проверить очередь / выполнить squash merge |

```bash
hoverstare providers
hoverstare rules check src/pipeline.rs
hoverstare review --repo owner/repo --pr 123 --preview
hoverstare review --repo owner/repo --pr 123 --dry-run --route agy@main
hoverstare session export --scope pr-31 --out pr31-bundle.json
```

---

## Подключаемые движки, провайдеры и непрерывность сессий

### Именованные провайдеры и трёхуровневая маршрутизация

9 встроенных пресетов (`openai`, `openai-chat`, `anthropic`, `gemini`, `deepseek`, `kimi`, `openrouter`, `commandcode`, `opencode-go`) позволяют задать `[providers.*]` без хранения ключей в репозитории (`auth = "api_key"` в фазе 1). Приоритет: CLI → `--with` → маркер ветки → ENV → TOML.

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

### Внешние CLI-движки и Loopback Relay

При `[agents] allow_exec = true` внешние CLI (`claude`, `codex`, `agy`, `opencode`, `pi`) запускаются с `env_clear()`, изолированными каталогами, проверкой возможностей CLI, защитой fork PR и таймаутами `killpg`, общаясь через локальный `127.0.0.1:0` Relay с трансляцией Canonical Stream IR и failover до первого байта.

### Кросс-движковые сессии и восстановление

`SessionHub` ведёт `notebook.jsonl`, `handoff.json`, `context-packet.md`, изолированный `vendors/` и `artifacts/wip-round-N.patch`. При сбое сохраняется патч и публикуется отчёт, а при перезапуске передаётся блок уроков предыдущего запуска; `hoverstare session export|import` переносит сессию целиком.

---

## Режим разработки: Issue и PR как IDE

### Жизненный цикл задачи

Создайте Issue и упомяните `@hoverstare` для обсуждения, затем `@hoverstare go` откроет PR. Новые инструкции `@hoverstare <задача>` выполняются по очереди и при нехватке бюджета продолжаются автоматически (до 10 раундов), не затирая коммиты разработчиков. `@hoverstare merge` завершает PR с удалением ветки.

### Права доступа и идентичность бота

Выдайте `contents: write` и `issues: write`. `app_id`/`app_private_key` даёт профиль `hoverstare[bot]`, а `gh_pat` гарантирует запуск проверок после пуша бота. См. [docs/web-ide.md](../../docs/web-ide.md) и [docs/deploy.md](../../docs/deploy.md).

### Ограничения и GPG-подпись

Доступ к командам есть только у коллабораторов. Настройте `commit_identity`, `commit_author` и `HOVERSTARE_GPG_PRIVATE_KEY` для отметки **Verified**.

---

## HoverStare in Action

Пять подробных пошаговых сценариев собраны в [главе 5 · HoverStare in Action](../../docs/guide/05-in-action.md) (PR-ревью, переключение `cc-ds`/`opencode-ds`, голосование 6 движков, полный цикл Issue → PR → Merge, восстановление после таймаута), а шесть разборов реальных инцидентов — в [главе 6](../../docs/guide/06-case-studies.md).

---

## Инструкции репозитория

Правила читаются строго **из базовой ветки** (`hoverstare.md` / `.hoverstare/*.md` → `AGENTS.md` → `CLAUDE.md` / `.cursorrules`), исключая подмену из ветки PR.

---

## Справочное руководство

Полное пошаговое издание ([Веб-версия на Pages](https://liuchong.org/hoverstare/pages/guide.html) · [Оглавление](../../docs/guide/README.md)): [Гл. 1](../../docs/guide/01-introduction.md) · [Гл. 2](../../docs/guide/02-common-commands.md) · [Гл. 3](../../docs/guide/03-command-and-config-reference.md) · [Гл. 4](../../docs/guide/04-features-deep-dive.md) · [Гл. 5](../../docs/guide/05-in-action.md) · [Гл. 6](../../docs/guide/06-case-studies.md) · [Гл. 7](../../docs/guide/07-scenarios-and-troubleshooting.md). Дополнительно: [Pipeline](../../docs/pipeline.md) · [Serve](../../docs/deploy.md) · [Threat Model](../../docs/threat-model.md).

---

## Частые вопросы

- **`model not found`?** Укажите модель для OpenAI-совместимого API в `HOVERSTARE_MODEL` или TOML.
- **Ошибка 400 по `temperature`?** Установите `set_temperature = false`.
- **Баннер `1 workflow awaiting approval`?** Используйте PAT коллаборатора в `gh_pat`. Подробнее — в [главе 7](../../docs/guide/07-scenarios-and-troubleshooting.md).

---

## Локальная разработка

```bash
cargo run -- review --repo owner/repo --pr 123 --preview --format json
cargo run -- review --repo owner/repo --pr 123 --dry-run
cargo test
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify-all.sh --strict
```

---

## Участие

См. [`CONTRIBUTING.md`](../../CONTRIBUTING.md) для правил коммитов, шлюзов качества и spec-first процесса.

---

## История звёзд и контрибьюторы

Обновляется ежедневно с помощью [RepoScope](https://github.com/liuchong/reposcope) в ветке `reposcope`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history-dark.svg">
  <img alt="Star History" src="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history.svg">
</picture>

![Contributors](https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/contributors.svg)

---

## Лицензия

[1PL — One Public License](https://license.pub/1pl/)
