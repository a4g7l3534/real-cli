"""Extrae el prompt de sistema de Real tal como lo compone main.rs::compose()
y ext.rs::context(), y lo escribe en docs/system-prompt.md."""

import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs" / "system-prompt.md"

RAW = re.compile(r'const\s+([A-Z_0-9]+)\s*:\s*&str\s*=\s*r#"(.*?)"#;', re.S)
PLAIN = re.compile(r'const\s+([A-Z_0-9]+)\s*:\s*&str\s*=\s*"((?:[^"\\]|\\.)*)";', re.S)


def consts(path):
    text = (ROOT / path).read_text(encoding="utf-8")
    found = {}
    for name, body in RAW.findall(text):
        found[name] = body.strip("\n")
    for name, body in PLAIN.findall(text):
        found[name] = body.encode().decode("unicode_escape")
    return found


FILES = {p: consts(p) for p in
         ("src/main.rs", "src/ext.rs", "src/style.rs", "src/subagent.rs", "src/team.rs")}


def get(name):
    for f, table in FILES.items():
        if name in table:
            return table[name]
    raise KeyError(name)


def tool_defs():
    """name -> description de los def(...) literales de mcp.rs::all_defs."""
    found = {}
    literal = re.compile(r'def\(\s*"([^"]+)",\s*"((?:[^"\\]|\\.)*)"')
    pair = re.compile(r'"name"\s*:\s*"([^"]+)"\s*,\s*"description"\s*:\s*"((?:[^"\\]|\\.)*)"')
    for f in ("src/mcp.rs", "src/team.rs", "src/ext.rs", "src/jobs.rs"):
        src = (ROOT / f).read_text(encoding="utf-8")
        for name, desc in literal.findall(src) + pair.findall(src):
            found.setdefault(name, " ".join(desc.encode().decode("unicode_escape").split()))
    about = (ROOT / "src/harness.rs").read_text(encoding="utf-8")
    found["harness"] = re.search(r'const ABOUT: &str = "((?:[^"\\]|\\.)*)"', about).group(1)
    order = ["read", "write", "edit", "list", "glob", "grep", "bash", "todo", "webfetch",
             "memory", "job", "harness", "skill", "subagent", "codemode",
             "team_message", "team_task", "team_status", "team_spawn", "team_wait", "team_close"]
    return [(n, found[n]) for n in order if n in found]


def steering():
    blocks = []
    for p in sorted((ROOT / ".jarvis" / "steering").glob("*.md")):
        blocks.append((p.name, p.read_text(encoding="utf-8").strip()))
    return blocks


def memory():
    p = ROOT / ".jarvis" / "memory.md"
    return p.read_text(encoding="utf-8").strip() if p.exists() else ""


def agents_md(path):
    p = ROOT / path
    return p.read_text(encoding="utf-8").strip() if p.exists() else ""


md = []
w = lambda *parts: md.append("".join(parts))

w("# System prompt de Real (real-cli)\n")
w("Generado desde el codigo por `scripts/dump-system-prompt.py`. No editar a mano: "
  "regenerar con `python scripts/dump-system-prompt.py`.\n")
w("Real no envia un mensaje `system` aparte. `compose()` en `src/main.rs` pega todo lo de "
  "abajo delante del primer mensaje de la sesion (`PREAMBLE` se consume con `swap(false)`), "
  "y termina con `ext::context()` justo antes del texto del usuario:\n")
w("```")
w("BASE_PROMPT + modo (BUILD | PLAN | ORCH) + AUTO + CODEMODE + TEAM + REVIEW + ext::context() + \"\\n\\n\" + texto del usuario")
w("```\n")
w("`ext::context()` (`src/ext.rs`) concatena en este orden: `ODD_PROMPT`, `STYLE_PROMPT`, "
  "`style::VOICE`, `style::AUTHORSHIP`, `SELF_PROMPT`, steering del proyecto, "
  "`AGENTS.md` descubiertos, memoria, skills, powers, herramientas propias del harness, "
  "subagentes propios, agente activo, salida del hook SessionStart y lo que quede pendiente "
  "tras una compactacion.\n")

w("## 1. BASE_PROMPT\n")
w("Fuente: `src/main.rs`, const `BASE_PROMPT`.\n")
w("```text")
w(get("BASE_PROMPT"))
w("```\n")

w("## 2. Prompt de modo (uno solo)\n")
w("Fuente: `src/main.rs`. `compose()` elige `ORCH_PROMPT` si el modo orquestador esta activo, "
  "si no `PLAN_PROMPT` si esta el modo plan, si no `BUILD_PROMPT`.\n")
for name, label in (("BUILD_PROMPT", "BUILD (por defecto)"),
                    ("PLAN_PROMPT", "PLAN"),
                    ("ORCH_PROMPT", "ORCHESTRATOR")):
    w(f"### {label}\n")
    w("```text")
    w(get(name))
    w("```\n")

w("## 3. Modos que se suman\n")
w("Fuente: `src/main.rs`. Se anaden en este orden cuando su flag esta activo "
  "(AUTO, REVIEW y CODEMODE vienen activos por defecto).\n")
for name, label, default in (
        ("AUTO_PROMPT", "AUTONOMOUS", "activo"),
        ("CODEMODE_PROMPT", "CODEMODE ONLY", "activo"),
        ("TEAM_PROMPT", "TEAM", "solo con equipo habilitado y sin modo plan"),
        ("REVIEW_PROMPT", "THINK-BEFORE-SEND", "activo")):
    w(f"### {label} ({default})\n")
    w("```text")
    w(get(name))
    w("```\n")

w("## 4. ODD_PROMPT\n")
w("Fuente: `src/ext.rs`, primera pieza de `context()`.\n")
w("```text")
w(get("ODD_PROMPT").strip())
w("```\n")

w("## 5. STYLE_PROMPT\n")
w("Fuente: `src/ext.rs`. Es un bloque Markdown, ya con su titulo `# Writing style`.\n")
w(get("STYLE_PROMPT").strip(), "\n")

w("## 6. VOICE\n")
w("Fuente: `src/style.rs`. Se pega tambien en subagentes y companeros de equipo.\n")
w("```text")
w(get("VOICE").strip())
w("```\n")

w("## 7. AUTHORSHIP\n")
w("Fuente: `src/style.rs`.\n")
w("```text")
w(get("AUTHORSHIP").strip())
w("```\n")

w("## 8. SELF_PROMPT\n")
w("Fuente: `src/ext.rs`.\n")
w(get("SELF_PROMPT").strip(), "\n")

w("## 9. Bloques dinamicos de este proyecto\n")
w("Estos van dentro de `ext::context()` y cambian con el contenido real de `.jarvis/` y del "
  "repositorio. Aqui aparece lo que hay hoy.\n")

w("### Steering (`.jarvis/steering/*.md`)\n")
blocks = steering()
if blocks:
    for name, body in blocks:
        w(f"#### {name}\n")
        w(body, "\n")
else:
    w("(vacio)\n")

w("### `.jarvis/AGENTS.md` y `AGENTS.md`\n")
for p in (".jarvis/AGENTS.md", "AGENTS.md"):
    body = agents_md(p)
    w(f"#### {p}\n")
    w((body if body else "(no existe)"), "\n")

w("### Memoria (`.jarvis/memory.md`)\n")
mem = memory()
w((f"```text\n{mem}\n```" if mem else "(vacia)"), "\n")

w("### Skills y powers\n")
skills = sorted(p.parent.name for p in (ROOT / ".jarvis" / "skills").glob("*/SKILL.md"))
powers = sorted(p.parent.name for p in (ROOT / ".jarvis" / "powers").glob("*/POWER.md"))
w(f"- skills: {', '.join(skills) if skills else '(ninguna)'}")
w(f"- powers: {', '.join(powers) if powers else '(ninguno)'}\n")

w("### Subagentes propios (`.jarvis/agents/*.md`)\n")
own = sorted(p.stem for p in (ROOT / ".jarvis" / "agents").glob("*.md"))
w(f"- {', '.join(own) if own else '(ninguno)'}\n")

w("### Herramientas propias (`.jarvis/customtools/*.json`)\n")
tools = sorted(p.stem for p in (ROOT / ".jarvis" / "customtools").glob("*.json"))
w(f"- {', '.join(tools) if tools else '(ninguna)'}\n")

w("## 10. Prompt de subagente\n")
w("Fuente: `src/subagent.rs`. `drive()` arma `COMMON + rol + VOICE + AUTHORSHIP` y luego "
  "`Task:` con el encargo. Los roles `explore` y `review` son de solo lectura.\n")
w("### COMMON\n")
w("```text")
w(get("COMMON"))
w("```\n")
for name in ("EXPLORE", "REVIEW", "GENERAL"):
    w(f"### {name}\n")
    w("```text")
    w(get(name))
    w("```\n")

w("## 11. Prompt de companero de equipo\n")
w("Fuente: `src/team.rs`, const `TEAM_COMMON`. El equipo experimental usa este texto en lugar "
  "de `COMMON`.\n")
w("```text")
w(get("TEAM_COMMON"))
w("```\n")

w("## 12. Herramientas que ve el modelo\n")
w("Fuente: `src/mcp.rs`, `all_defs()` y `tool_defs()`. En modo CODEMODE ONLY solo pasan "
  "`codemode` y `todo`; en subagentes se oculta `subagent`; en solo lectura se ocultan las "
  "herramientas de escritura. Las descripciones tambien forman parte de lo que el modelo lee.\n")
for name, desc in tool_defs():
    d = " ".join(desc.split())
    w(f"- **{name}**: {d}")

OUT.parent.mkdir(parents=True, exist_ok=True)
OUT.write_text("\n".join(md) + "\n", encoding="utf-8")
print(f"{OUT} · {len(OUT.read_text(encoding='utf-8'))} bytes")
