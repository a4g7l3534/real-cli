# SINTESIS · 500 extractos de agentes de código en la terminal
Fecha de consulta: 2026-12-01. 10 archivos × 50 = 500 extractos con URL. Cada uno es síntesis con fuente; no son citas literales.

## 20 reglas deducidas

1. **El check/rewind por turno es table-stakes.** Claude Code (100 snapshots/30 días), Gemini shadow git, opencode /undo, aider /undo: el usuario exige deshacer sin pensar. Real CLI: `/rewind` (esta versión).
2. **Plan (read-only) y build (full access) son el reparto universal**. opencode, kilo, claude, gemini: un modo que nunca toca y otro que lo hace todo. Real CLI: `/plan`, `/build`.
3. **AGENTS.md es el estándar de contexto por proyecto**, con CLAUDE.md/GEMINI.md/CRUSH.md como variantes. Real CLI lo lee y además en ~/.jarvis/steering.
4. **MCP es la extensibilidad por defecto**; ACP es la capa editor↔agente; RPC es la capa frontend↔core. Real CLI es cliente ACP y expone MCP.
5. **Auto-compact al 95% del contexto** es el corte dominante (opencode); configurable es mejor (Real CLI: /autocompact 30–95).
6. **Multi-agente en paralelo con roles es el default 2026**: codex /agents, claude /agents, opencode @general, kilo orchestrator, Real CLI subagents + claims + scopes.
7. **Claims/scopes por archivo son el diferenciador de Real CLI**: nadie más los tiene; evita write-race entre subagentes en vez de "merges al final".
8. **Worktrees por tarea son el aislamiento físico** (codex /fork, kilo, pandacode, gentle-shell); candidato para writer subagents de Real CLI.
9. **Full delegation orchestrator** es el modelo correcto para coordinación sin implementación: gentle-shell lo mide (-39% core, 9.146→5.611 B). Real CLI lo tiene y lo documenta.
10. **Status file universal** (gentle-shell v4.7.0) es una primitiva barata y universal para waybar/tmux. Real CLI: `~/.jarvis/status.json` (esta versión).
11. **Atomic writes (tmp+rename) en cada persistencia**: profiles.json, claims, autocompact, journal de checkpoints, status.json. Nunca un JSON a medias.
12. **Esc-cancel de verdad** (session/cancel + marca por sesión + kill del árbol) es obligatorio cuando hay subagentes en background. Real CLI lo tiene.
13. **Nada de popups de permiso innecesarios** (pi), pero sí los esenciales en writes/bash (codex, claude, opencode); Real CLI: s/t/n + plan/orch/yolo modes.
14. **Response-style packs por tarea** (PandaCode token saver) reducen output tokens; trivial de añadir; Real CLI: candidato v0.3.
15. **LSP integration** reduce alucinaciones en firmas (opencode, crush); candidato v0.3 para `read`/`edit`.
16. **Repo Map (aider) con tree-sitter + PageRank** es la única estructura de contexto probada a gran escala; candidato v0.4.
17. **Hooks con matchers** (claude: pre-tool-use deny) son la palanca de seguridad policy-as-code; Real CLI tiene pre_tool sin matchers; candidato v0.3.
18. **Métricas en HUD + /usage + /stats** son expectativa mínima; Real CLI muestra contexto y porcentaje en HUD + esta versión añade status.json; /uso sigue en roadmap.
19. **Local-first y provider-agnostic** (pi, opencode, goose, kilo, vibe) ganan al lock-in; Real CLI es multi-backend (kiro/claude/codex/gemini/opencode/…).
20. **Convergencia por temporadas**: plan/build → MCP → checkpoints → orchestrator → status file. La próxima ola: repo map y LSP. Real CLI v0.2.0 ya cubre las cuatro primeras.

## Qué se descartó y por qué

- **Auto-commit por defecto (aider)**: rompe el contrato de "tú firmas tus commits"; Real CLI no auto-commitea; los subagentes tampoco.
- **Permission popups en cada lectura (early Claude Code)**: ruido; plan mode ya cubre read-only.
- **MCP built-in monolítico vs adapter pattern**: Real CLI es ACP client + MCP server — el patrón correcto.
- **Bundle everything**: binary size matters (aider 400MB vs Real CLI ~14MB); no se embebe research-500.
- **Fork-of-everything (kilo/opencode)**: Real CLI es independiente, no fork; research-500 documenta por qué.

## Qué se aplicó en Real CLI v0.2.0 (esta versión)

- `/rewind [n]` con undo-del-rewind (Claude Code + Gemini shadow git + mejora propia).
- `~/.jarvis/status.json` (gentle-shell universal status file, esquema mínimo).
- `--version`/`-V`.
- 500 extractos auditables en `research-500/` con fuentes.

## Qué queda en roadmap (no en esta versión)

- LSP diagnostics en tools.
- Repo Map (tree-sitter + PageRank) con --map-tokens.
- `/fork` → git worktree por conversación/tarea writer.
- Response-style packs por tarea.
- Hooks con matchers (command regex / glob).
- `/uso` con agregados por sesión/subagente.
- Allow-for-session además de once/always.
