<p align="center">
  <img src="../../.github/assets/logo.svg" width="128" alt="hoverstare logo" />
  <h1 align="center">HoverStare</h1>
  <p align="center">
    <b>Revisión de código con IA que realmente lee tu repositorio — y desarrolla dentro del PR.</b>
  </p>
  <p align="center">
    <i>Inspirado en el gag «凌空瞪» de Stephen Chow: un ojo flotante observando cada línea.</i>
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
    <a href="README.de.md">Deutsch</a> ·
    <b>Español</b>
  </p>
</p>

<br/>

HoverStare es un agente de revisión de código y desarrollo conversacional para GitHub escrito en Rust y distribuido en un único binario estático. En lugar de evaluar un diff aislado de una sola vez, explora el repositorio con herramientas de solo lectura, ejecuta votación paralela más un verificador independiente y sigue cada hallazgo mediante huella oculta hasta su resolución.

---

## ¿Por qué HoverStare?

- 🔍 **Conciencia del repositorio.** `read_file`, `grep`, `glob`, `list_dir`, `show_base_file` y `git_log` verifican invocaciones fuera del diff.
- 🗳️ **Votación multipase + verificador.** Pasadas paralelas agrupan hallazgos y los votos únicos pasan por un verificador estricto con esquema (`confidence >= 0.6`).
- 📌 **Anclaje exacto y revisión incremental.** Las líneas se ajustan al diff real y las actualizaciones solo revisan el delta cerrando hilos corregidos.
- 🔌 **6 motores y cambio multi-proveedor.** Combina `builtin`, `claude`, `codex`, `agy`, `opencode` y `pi` sobre un relay loopback local (`127.0.0.1:0`) con traducción Canonical Stream IR y failover.
- 🛠️ **Modo Desarrollo Issue → PR.** Planifica en un issue, abre el PR con `@hoverstare go`, encola tareas, firma con GPG y fusiona con `@hoverstare merge`.
- 🛡️ **Seguridad fail-open en CI.** Errores de configuración salen con `exit 1`; fallos de red LLM no bloquean CI (`exit 0`); las CLI externas usan `env_clear()`.

---

## Cómo funciona

```mermaid
flowchart LR
    A[PR / Comentario / CLI] --> B[Enrutamiento de tres capas]
    B -->|builtin| C[Cliente nativo de 4 protocolos]
    B -->|claude / codex / agy / opencode / pi| D["Relay Loopback (127.0.0.1:0)<br/>pass-through / Stream IR + failover"]
    D --> E["CLI aislada (env_clear + timeout killpg)"]
    C --> F[Votación / Verificador / Bucle dev]
    E --> F
    F --> G["SessionHub (notebook.jsonl · parche wip)<br/>+ revisión precisa / commit firmado"]
```

---

## Inicio rápido (2 minutos)

**1. Añade `.github/workflows/hoverstare.yml`**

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

**2. Configura credenciales LLM**: `ANTHROPIC_API_KEY` o `OPENAI_API_KEY` + `OPENAI_BASE_URL` + `HOVERSTARE_MODEL`, o declara `[providers.*]` en `.github/hoverstare.toml` (ver [Capítulo 3](../../docs/guide/03-command-and-config-reference.md)).

---

## Comandos frecuentes

| Comando | Contexto | Efecto |
|---|---|---|
| `@hoverstare review` | PR | Forzar una revisión completa |
| `@hoverstare explain` | PR / hilo | Explicar un hallazgo en lenguaje claro |
| *Responder en el hilo* | Hilo de revisión | Continuar debate sin mencionar `@hoverstare` |
| `@hoverstare providers` | PR / Issue | Mostrar tabla redactada de proveedores |
| `@hoverstare use <target>` / `use default` | PR | Fijar o restablecer la ruta del hilo |
| `@hoverstare --with claude@main review` | PR / Issue | Anulación puntual (`--with`, `--agent`, `--provider`) |
| `@hoverstare go` | Issue | Crear rama y abrir PR con el plan |
| `@hoverstare <tarea>` | PR | Encolar ronda de desarrollo en el PR |
| `@hoverstare queue` / `@hoverstare merge` | PR | Ver cola / squash-merge cuando todo esté en verde |

```bash
hoverstare providers
hoverstare rules check src/pipeline.rs
hoverstare review --repo owner/repo --pr 123 --preview
hoverstare review --repo owner/repo --pr 123 --dry-run --route agy@main
hoverstare session export --scope pr-31 --out pr31-bundle.json
```

---

## Motores acoplables, enrutamiento multi-proveedor y continuidad de sesión

### Proveedores nombrados y enrutamiento en tres capas

9 presets integrados (`openai`, `openai-chat`, `anthropic`, `gemini`, `deepseek`, `kimi`, `openrouter`, `commandcode`, `opencode-go`) permiten definir `[providers.*]` sin guardar secretos (`auth = "api_key"` en Fase 1). Prioridad: CLI → `--with` → marcador PR → ENV → TOML.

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

### CLI externas aisladas y relay loopback

Con `[agents] allow_exec = true`, `claude`, `codex`, `agy`, `opencode` y `pi` corren con `env_clear()`, hogares aislados, sondeo de flags, protección fork PR y timeouts `killpg` sobre `127.0.0.1:0` con tokens de un solo uso.

### Sesiones entre motores y recuperación ante fallos

`SessionHub` guarda `notebook.jsonl`, `handoff.json`, `context-packet.md`, `vendors/` y `artifacts/wip-round-N.patch`. Al reintentar tras un fallo inyecta `[PREVIOUS RUN STATE & LESSONS LEARNED]`; `hoverstare session export|import` migra sesiones.

---

## Modo Desarrollo: Issues y PRs como IDE de IA

### Flujo de una funcionalidad

Debate en Issue con `@hoverstare`, pasa a código con `@hoverstare go`, encola rondas `@hoverstare <tarea>` (hasta 10 rondas auto-continuadas) y cierra con `@hoverstare merge`.

### Configuración e identidad de marca

Otorga `contents: write` e `issues: write`. Usa `app_id`/`app_private_key` para publicar como `hoverstare[bot]` y `gh_pat` para disparar CI tras pushes del bot. Ver [docs/web-ide.md](../../docs/web-ide.md) y [docs/deploy.md](../../docs/deploy.md).

### Notas y firma GPG

Solo colaboradores ejecutan comandos. Configura `commit_identity`, `commit_author` y `HOVERSTARE_GPG_PRIVATE_KEY` para firma **Verified**.

---

## HoverStare in Action

Cinco guías prácticas completas están en el [Capítulo 5 · HoverStare in Action](../../docs/guide/05-in-action.md) y seis casos de estudio técnicos en el [Capítulo 6](../../docs/guide/06-case-studies.md).

---

## Instrucciones del repositorio

Las reglas (`hoverstare.md` / `.hoverstare/*.md` → `AGENTS.md` → `CLAUDE.md` / `.cursorrules`) se leen únicamente **desde la rama base** para impedir inyecciones desde el PR.

---

## Manual completo

Consulta el libro completo ([Guía interactiva](https://liuchong.org/hoverstare/pages/guide.html) · [Índice](../../docs/guide/README.md)): [Cap. 1](../../docs/guide/01-introduction.md) · [Cap. 2](../../docs/guide/02-common-commands.md) · [Cap. 3](../../docs/guide/03-command-and-config-reference.md) · [Cap. 4](../../docs/guide/04-features-deep-dive.md) · [Cap. 5](../../docs/guide/05-in-action.md) · [Cap. 6](../../docs/guide/06-case-studies.md) · [Cap. 7](../../docs/guide/07-scenarios-and-troubleshooting.md). Extras: [Pipeline](../../docs/pipeline.md) · [Serve](../../docs/deploy.md) · [Threat Model](../../docs/threat-model.md).

---

## FAQ

- **`model not found`?** Especifica el modelo en endpoints compatibles con OpenAI.
- **400 `temperature` inválido?** Configura `set_temperature = false`.
- **`1 workflow awaiting approval`?** Pasa un PAT de colaborador en `gh_pat`; ver [Capítulo 7](../../docs/guide/07-scenarios-and-troubleshooting.md).

---

## Desarrollo local

```bash
cargo run -- review --repo owner/repo --pr 123 --preview --format json
cargo run -- review --repo owner/repo --pr 123 --dry-run
cargo test
cargo clippy --workspace --all-targets -- -D warnings
./scripts/verify-all.sh --strict
```

---

## Contribuir

Consulta [`CONTRIBUTING.md`](../../CONTRIBUTING.md) para ver las puertas de calidad y convenciones.

---

## Historial de estrellas y colaboradores

Actualizado a diario por [RepoScope](https://github.com/liuchong/reposcope) en la rama `reposcope`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history-dark.svg">
  <img alt="Star History" src="https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/star-history.svg">
</picture>

![Contributors](https://raw.githubusercontent.com/liuchong/hoverstare/reposcope/assets/reposcope/contributors.svg)

---

## Licencia

[1PL — One Public License](https://license.pub/1pl/)
