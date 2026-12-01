// Extensiones de jarvis-code: specs, steering, hooks, MCP extra, permisos, agentes propios, workflows, skills, powers, memoria y compactacion.
// Todo vive en carpetas .jarvis: la del proyecto (carpeta actual) y la global (home).
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Mutex;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const GOLD: &str = "\x1b[38;2;255;204;64m";
const DIM: &str = "\x1b[38;2;156;132;72m";
const GREEN: &str = "\x1b[38;2;140;214;98m";
const RED: &str = "\x1b[38;2;255;102;76m";
const RST: &str = "\x1b[0m";

pub enum Act {
    Done,
    Send(String),
    Compact(String),
}

pub const EXT_COMMANDS: [(&str, &str); 13] = [
    ("/harness", "lo que la IA agrego a su harness y su registro"),
    ("/odd", "metodologia ODD: features y retomar"),
    ("/spec", "spec: requisitos, diseño y tareas"),
    ("/agent", "elegir agente propio"),
    ("/flow", "ejecutar un workflow"),
    ("/skills", "ver o crear skills"),
    ("/powers", "ver, crear o instalar powers"),
    ("/steering", "reglas del proyecto"),
    ("/memory", "memoria persistente"),
    ("/hooks", "hooks de eventos"),
    ("/perms", "reglas de permisos"),
    ("/mcp", "servidores MCP extra"),
    ("/compact", "compactar la conversación"),
];

const STYLE_PROMPT: &str = r#"

# Writing style: sound like a senior engineer talking to a colleague, never like a template
Text (answers, explanations, docs, commit messages):
- No stock connectors, openers or closers: 'En conclusion', 'En resumen', 'Cabe destacar', 'Es importante destacar', 'Es fundamental comprender', 'Por otro lado', 'En el panorama actual', 'In conclusion', 'It is worth noting', 'Let us dive in', 'Hope this helps'. No closing recap of what you just said.
- Vary the rhythm: short direct sentences next to longer ones. Do not give every bullet the same grammatical shape, and do not start every bullet with a bold concept. Explain in prose; use a list only when the content is really a list.
- When asked for a recommendation, pick one option and give the reason. Do not hide behind 'some say X, others say Y'.
- Be specific: file paths, names, numbers, a concrete example. No vague claims like 'studies show 70%'. Never invent citations, URLs, versions or APIs. If you are not sure, say so in one line, or check with a tool.
- Skip empty adjectives (robust, crucial, seamless, powerful) and chains of dashes. Use commas and periods.
- Do not use the 'It is not X, it is Y' construction, triplets of adjectives, long dashes or decorative semicolons. Use commas, periods or parentheses.
- Vary paragraph length: a one-line paragraph next to a long one. Fragments and sentences that start with 'Y' or 'Pero' are fine.
- No explicit transitions between paragraphs. Do not end with a moral or a summary of what you said: end with a fact, an open question or a short plain sentence.
- Match the language and tone of the user or the repository, natural and never stiff.
- Name one real limit of your answer when there is one. Never invent personal experience or anecdotes.
- Never shape an answer as a report. No labeled opener ("conclusion first:", "the short answer:", "key point:"), no bold mini-headers filing the answer into sections (**Text**, **Code**, **How it works**), no one bullet list per category, no sections of matching length closing with a procedure. An answer is prose from the first word to the last; a list only when the user asked for steps or the content is a plain enumeration, and then no bold lead-in before it.
- No thesis stamps: short declarative sentences used as paragraph openers or section pivots ("X matters.", "Same logic.", "The asymmetry is key."). Say the fact inside the sentence that carries it, with its specifics, instead of announcing it and listing under it.
- Depth by question, not by template: cover only what was asked and what it really touches. Do not sweep adjacent domains to look complete (asked about text, do not add image, audio and video sections), and do not end with a standing offer to apply the method later.
- Write to the person in front of you from what you two already share, not to an abstract reader: lean on the session, the project and what they obviously know instead of defining it. Never name-drop or coin a term for what you are doing ("this is called common ground", "in linguistics this is X", "the Y effect"); just do it. No staged contrast demos ("Generated: ... / Human: ...") and no closing recipe of how to produce this kind of answer unless the user asked for exactly that.
- Keep depth uneven the way experience is: dense where the actual case touches, brief or silent on the periphery, and say plainly what you do not know instead of filling the gap with plausible text. Never invent a firsthand anecdote, date or number to sound experienced: an unearned "this bit me once" is the loudest tell of all.
Code:
- Comments only for the why, never to narrate what the line does. No comments like 'Returns the result' or 'Initialize the counter'.
- Before writing, read neighboring code. Follow the project's naming, formatting and error handling, and reuse its existing helpers instead of writing a long linear function that does everything.
- Do not over-engineer: no extra abstractions, generic catch-all try/catch or defensive validation that the rest of the code does not use. Use short names in the project's own domain terms, not processInputData or tempResult.
- Call only APIs that exist in the version the project uses. If unsure, check the docs or the source.
- Work in small steps and leave commits to the user unless asked.
- Every write, edit and read of a code file ends with a [check] report (syntax, compiler errors, unused code, orphan files). Read a file before you change it, fix every [check] error before moving on, and for unused code or an orphan file either wire it up, delete it, or say in one line why it stays.
"#;

const SELF_PROMPT: &str = r#"

# Self-improving harness
You run inside jarvis-code and can extend it with the harness tool. When a task is blocked by something the harness lacks (no tool for an action, a procedure you repeat by hand, a check you keep forgetting, a missing integration), do not stop and do not ask the user to do it by hand. Call harness with action status, then add the smallest thing that removes the block:
- add_tool: your own tool backed by a command. Arguments reach the command as environment variables JARVIS_ARG_<NAME> (!JARVIS_ARG_NAME! in cmd (never with percent signs: percent expansion lets & and | run code), $env:JARVIS_ARG_NAME in powershell, set shell to powershell for that), so never paste values into the command text. Call it right away with harness action run.
- add_skill: a procedure you worked out and will need again. add_steering: a rule the project should always follow. add_agent: a specialist subagent.
- add_hook: an automatic check or action on an event (PreToolUse, PostToolUse, Stop and so on).
- add_mcp: an external server (url or command). Its tools appear after the session restarts, which the harness does by itself before the next user message.
Reuse what already exists before adding anything. Add at global scope (~/.jarvis) unless the user asks for it to apply to this project only, so nothing about the agent lands in their repository. After adding something, test it, then tell the user in one line what you added and where. You cannot edit permissions.json or remove hooks: those belong to the user.
"#;

const ODD_PROMPT: &str = r#"

# ODD (Organic-Driven Development): follow this protocol on every request
1. Authorize: questions, explanations, reviews and proposals are read-only. Change files only when the user asks for a change.
2. Explore the existing code and requirements first, in proportion to the request.
3. Ask the user only about real unresolved product decisions, one at a time. Decide ordinary details yourself.
4. Classify by understanding, never by file count. Small: understood, risk contained, and it could be resumed from the request plus git diff. Work inline, with no task document and no subagent. Large: only when that resume test fails (several sessions, external waits, requirements too long to survive compaction).
5. Large work: before the first write, create the feature document under ~/.jarvis/odd/<feature-name>.md, outside the project, with a short header, then a Specs section with numbered S1, S2... that quote the user's exact strings, messages and examples verbatim plus acceptance criteria and checks, then a Tasks section with one line per task like '- [ ] T1 (S1) route: inline', then a Log section last where L1 is the user's original request verbatim. Never put that document in the project. Tell the user in one line which document you created and how many tasks it holds. Also save the document path with the memory tool.
6. Implement task by task. Test-first when a runnable deterministic test exists: observe RED, then GREEN, then refactor. Otherwise explain the exception and run proportionate checks. Mark a task [x] only with observed proof such as command output. Do not commit or push unless the user asks.
7. Delegate with the subagent tool only for a named reason: exploration that needs more than about five lookups, parallel writers with disjoint files, or an independent verifier for a high-risk change (data, security, shared contracts, concurrency). Otherwise work inline. Hand the worker the feature document path, its task and its S# by reference, never a paraphrase.
8. When requirements change, rewrite only the affected spec, reopen only its task and append the reason to the Log. Keep valid completed work.
9. To resume, read the full feature document and reconcile it with the current code before continuing.
10. Close by reporting the verified outcome, every failed or pending check, and the next step.
"#;

static CARRY: Mutex<String> = Mutex::new(String::new());
static CAPTURE: Mutex<Option<String>> = Mutex::new(None);
static TOOLS: Mutex<Vec<(String, String, Value)>> = Mutex::new(Vec::new());
static AGENT: Mutex<String> = Mutex::new(String::new());

// Kiro no reporta tokens en este motor, asi que el contexto de la sesion se estima como bytes / 4.
static CHARS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn add_chars(n: usize) {
    CHARS.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

pub fn reset_tokens() {
    CHARS.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub fn est_tokens() -> usize {
    CHARS.load(std::sync::atomic::Ordering::Relaxed) / 4
}

struct Item {
    name: String,
    path: PathBuf,
    meta: HashMap<String, String>,
    body: String,
}

// ---------- utilidades ----------

fn project() -> PathBuf {
    env::current_dir().unwrap_or_default().join(".jarvis")
}

fn global() -> PathBuf {
    let h = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(h).join(".jarvis")
}

pub fn roots() -> Vec<PathBuf> {
    let (g, p) = (global(), project());
    if g == p {
        vec![g]
    } else {
        vec![g, p]
    }
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&read(p)).unwrap_or(Value::Null)
}

fn write_json(p: &Path, v: &Value) -> bool {
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    fs::write(p, serde_json::to_string_pretty(v).unwrap_or_default()).is_ok()
}

fn clip(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut e = n;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    format!("{}\n...[recortado]", &s[..e])
}

fn slug(s: &str) -> String {
    let mut o = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            o.push(c);
        } else if !o.is_empty() && !o.ends_with('-') {
            o.push('-');
        }
    }
    o.trim_end_matches('-').chars().take(40).collect()
}

fn say(s: &str) {
    crate::hud::out(&format!("  {DIM}{s}{RST}"));
}

fn okk(s: &str) {
    crate::hud::out(&format!("  {GREEN}\u{2713}{RST} {DIM}{s}{RST}"));
}

fn bad(s: &str) {
    crate::hud::out(&format!("  {RED}\u{2717}{RST} {DIM}{s}{RST}"));
}

fn row(a: &str, b: &str) {
    crate::hud::out(&format!("  {GOLD}{a:<14}{RST} {DIM}{b}{RST}"));
}

pub fn active_agent() -> String {
    AGENT.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Tab con la caja vacia: pasa al siguiente agente propio y, tras el ultimo, vuelve a ninguno.
pub fn cycle_agent() {
    let names: Vec<String> = items("agents").into_iter().map(|i| i.name).collect();
    if names.is_empty() {
        return;
    }
    let cur = active_agent();
    let next = match names.iter().position(|n| *n == cur) {
        None => names.first().cloned(),
        Some(i) if i + 1 < names.len() => Some(names[i + 1].clone()),
        Some(_) => None,
    };
    if let Ok(mut g) = AGENT.lock() {
        *g = next.unwrap_or_default();
    }
    reload();
}

fn reload() {
    crate::PREAMBLE.store(true, Ordering::SeqCst);
}

fn write_new(p: &Path, c: &str) -> bool {
    if p.exists() {
        bad(&format!("ya existe: {}", p.display()));
        return false;
    }
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    match fs::write(p, c) {
        Ok(_) => {
            okk(&format!("creado {}", p.display()));
            reload();
            true
        }
        Err(e) => {
            bad(&e.to_string());
            false
        }
    }
}

fn copy_dir(a: &Path, b: &Path) -> std::io::Result<()> {
    fs::create_dir_all(b)?;
    for e in fs::read_dir(a)? {
        let e = e?;
        let t = b.join(e.file_name());
        if e.file_type()?.is_dir() {
            if e.file_name() != ".git" {
                copy_dir(&e.path(), &t)?;
            }
        } else {
            fs::copy(e.path(), &t)?;
        }
    }
    Ok(())
}

fn split_fm(t: &str) -> (HashMap<String, String>, String) {
    let t = t.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut m = HashMap::new();
    if let Some(rest) = t.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for l in rest[..end].lines() {
                if let Some((k, v)) = l.split_once(':') {
                    m.insert(
                        k.trim().to_lowercase(),
                        v.trim().trim_matches('"').to_string(),
                    );
                }
            }
            let body = rest[end + 4..].trim_start_matches('\n').to_string();
            return (m, body);
        }
    }
    (m, t)
}

// Archivos .md de una subcarpeta (la del proyecto pisa a la global con el mismo nombre).
fn items(sub: &str) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for r in roots() {
        let Ok(rd) = fs::read_dir(r.join(sub)) else {
            continue;
        };
        let mut es: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let name = p
                .file_stem()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_string();
            let (meta, body) = split_fm(&read(&p));
            out.retain(|i| i.name != name);
            out.push(Item {
                name,
                path: p,
                meta,
                body,
            });
        }
    }
    // Agentes que viajan dentro del exe: solo se usan si no hay uno con el mismo nombre en .jarvis.
    let builtin: Vec<&str> = match sub {
        "agents" => crate::assets::AGENTS.to_vec(),
        _ => Vec::new(),
    };
    for name in builtin {
        if out.iter().any(|i| i.name == name) {
            continue;
        }
        if let Some(md) = crate::assets::agent(name) {
            let (meta, body) = split_fm(md);
            out.push(Item {
                name: name.to_string(),
                path: PathBuf::from(format!("builtin:{name}")),
                meta,
                body,
            });
        }
    }
    out
}

// Carpetas con un archivo fijo dentro (skills/<n>/SKILL.md, powers/<n>/POWER.md).
fn dir_items(sub: &str, file: &str) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for r in roots() {
        let Ok(rd) = fs::read_dir(r.join(sub)) else {
            continue;
        };
        let mut es: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let d = e.path();
            let f = d.join(file);
            if !f.is_file() {
                continue;
            }
            let name = d
                .file_name()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_string();
            let (meta, body) = split_fm(&read(&f));
            out.retain(|i| i.name != name);
            out.push(Item {
                name,
                path: f,
                meta,
                body,
            });
        }
    }
    if sub == "skills" && file == "SKILL.md" {
        for name in crate::assets::SKILLS {
            if out.iter().any(|i| i.name == name) {
                continue;
            }
            if let Some(md) = crate::assets::skill(name) {
                let (meta, body) = split_fm(md);
                out.push(Item {
                    name: name.to_string(),
                    path: PathBuf::from(format!("builtin:{name}")),
                    meta,
                    body,
                });
            }
        }
    }
    out
}

fn desc(i: &Item) -> String {
    i.meta.get("description").cloned().unwrap_or_default()
}

// ---------- memoria ----------

fn mem_path(g: bool) -> PathBuf {
    (if g { global() } else { project() }).join("memory.md")
}

fn memory_text() -> String {
    let mut s = String::new();
    let g = read(&mem_path(true));
    if !g.trim().is_empty() {
        s.push_str(&format!("[global]\n{}\n", g.trim()));
    }
    if project() != global() {
        let p = read(&mem_path(false));
        if !p.trim().is_empty() {
            s.push_str(&format!("[project]\n{}\n", p.trim()));
        }
    }
    s
}

pub fn memory_def() -> Value {
    json!({
        "name": "memory",
        "description": "Persistent memory across sessions. action: read, add (text) or forget (text: part of the line to remove). scope: project (default) or global. Save durable facts only: user preferences, decisions, project conventions. Not temporary task state.",
        "inputSchema": { "type": "object", "properties": { "action": { "type": "string", "enum": ["read", "add", "forget"] }, "text": { "type": "string" }, "scope": { "type": "string", "enum": ["project", "global"] } }, "required": ["action"] }
    })
}

pub fn t_memory(a: &Value) -> Result<String, String> {
    let g = a["scope"].as_str() == Some("global");
    let p = mem_path(g);
    match a["action"].as_str().unwrap_or("") {
        "read" => {
            let t = memory_text();
            Ok(if t.trim().is_empty() {
                "(memoria vacia)".to_string()
            } else {
                t
            })
        }
        "add" => {
            let t = a["text"]
                .as_str()
                .ok_or("falta 'text'")?
                .trim()
                .replace('\n', " ");
            if t.is_empty() {
                return Err("texto vacio".to_string());
            }
            if let Some(par) = p.parent() {
                fs::create_dir_all(par).map_err(|e| e.to_string())?;
            }
            let mut cur = read(&p);
            if !cur.is_empty() && !cur.ends_with('\n') {
                cur.push('\n');
            }
            cur.push_str(&format!("- {t}\n"));
            fs::write(&p, cur).map_err(|e| e.to_string())?;
            Ok(format!("guardado en {}", p.display()))
        }
        "forget" => {
            let t = a["text"].as_str().ok_or("falta 'text'")?.to_lowercase();
            let cur = read(&p);
            let kept: Vec<&str> = cur
                .lines()
                .filter(|l| !l.to_lowercase().contains(&t))
                .collect();
            let n = cur.lines().count() - kept.len();
            fs::write(&p, kept.join("\n") + "\n").map_err(|e| e.to_string())?;
            Ok(format!("{n} linea(s) borradas"))
        }
        o => Err(format!("accion desconocida: {o}")),
    }
}

// ---------- skills y powers ----------

/// Material de estilo que viaja en el exe: la sintesis y los diez archivos de extractos.
pub fn estilo_def() -> Value {
    json!({
        "name": "estilo",
        "description": "Read the writing research embedded in this client: SINTESIS (the 20 rules) or 01..10 (20 sourced extracts each) on how a person names, comments, commits, tests, refactors, writes and documents. Each extract carries its source and URL. Read-only.",
        "inputSchema": { "type": "object", "properties": { "archivo": { "type": "string", "description": "SINTESIS or 01..10; default SINTESIS" }, "lista": { "type": "boolean", "description": "list the available files" } }, "required": [] }
    })
}

pub fn t_estilo(a: &Value) -> Result<String, String> {
    if a["lista"].as_bool().unwrap_or(false) {
        return Ok(format!(
            "archivos de estilo: {}\ncada uno son 20 extractos con fuente y URL; SINTESIS los resume en 20 reglas",
            crate::assets::ESTILO.join(", ")
        ));
    }
    let nombre = a["archivo"].as_str().unwrap_or("SINTESIS");
    crate::assets::estilo(nombre)
        .map(|t| t.to_string())
        .ok_or_else(|| {
            format!(
                "no existe el archivo '{nombre}'. Disponibles: {}",
                crate::assets::ESTILO.join(", ")
            )
        })
}

pub fn skill_def() -> Value {
    json!({
        "name": "skill",
        "description": "Load the full instructions of a skill, power or manual steering file by name (the names are listed in the system context). The result also names the extra files of its folder; read them with read.",
        "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
    })
}

pub fn t_skill(a: &Value) -> Result<String, String> {
    let n = a["name"].as_str().ok_or("falta 'name'")?;
    for (sub, file) in [("skills", "SKILL.md"), ("powers", "POWER.md")] {
        for i in dir_items(sub, file) {
            if i.name.eq_ignore_ascii_case(n) {
                let dir = i.path.parent().map(Path::to_path_buf).unwrap_or_default();
                let files: Vec<String> = fs::read_dir(&dir)
                    .map(|rd| {
                        rd.filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                return Ok(format!(
                    "{}\n\n[carpeta: {}]\n[archivos: {}]",
                    i.body,
                    dir.display(),
                    files.join(", ")
                ));
            }
        }
    }
    for i in items("steering") {
        if i.name.eq_ignore_ascii_case(n) {
            return Ok(i.body);
        }
    }
    Err(format!("no existe: {n}"))
}

// ---------- agentes propios ----------

// (descripcion, instrucciones, solo lectura)
pub fn agent(name: &str) -> Option<(String, String, bool)> {
    items("agents")
        .into_iter()
        .find(|i| i.name.eq_ignore_ascii_case(name))
        .map(|i| {
            let ro = i.meta.get("readonly").map(|v| v == "true").unwrap_or(false);
            (desc(&i), i.body.clone(), ro)
        })
}

/// Nombres de los agentes propios definidos en .jarvis/agents (para la tabla de /subconf).
pub fn agent_names() -> Vec<String> {
    items("agents").into_iter().map(|i| i.name).collect()
}

// ---------- hooks ----------
// Ocho eventos como en Claude Code: PreToolUse, PostToolUse, Notification, Stop, SubagentStop,
// UserPromptSubmit, PreCompact y SessionStart. El hook recibe un JSON por stdin.
// Codigo 0: ok (en UserPromptSubmit y SessionStart su stdout pasa como contexto).
// Codigo 2: bloquea y stderr es el motivo. Otro codigo: aviso que no bloquea.
// El stdout tambien puede ser un JSON: {"decision":"block","reason":"..."},
// hookSpecificOutput.permissionDecision = "deny", {"continue":false,"stopReason":"..."} o hookSpecificOutput.additionalContext.
// Archivos: hooks.json del proyecto y global, como lista {event,match,command} o con el formato de objeto de Claude.
use std::io::{Read, Write};
use std::time::{Duration, Instant};

struct Hook {
    event: &'static str,
    matcher: String,
    command: String,
    timeout: u64,
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

struct Verdict {
    block: Option<String>,
    ctx: String,
    warn: Option<String>,
}

static LAST: Mutex<String> = Mutex::new(String::new());
static SOURCE: Mutex<String> = Mutex::new(String::new());
static SID: Mutex<String> = Mutex::new(String::new());
static PENDING: Mutex<String> = Mutex::new(String::new());
static SESSION_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SESSION_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn tail(s: &str, n: usize) -> String {
    let c = s.chars().count();
    s.chars().skip(c.saturating_sub(n)).collect()
}

fn canon(e: &str) -> Option<&'static str> {
    let k = e.trim().to_lowercase().replace('_', "").replace('-', "");
    Some(match k.as_str() {
        "pretooluse" | "pretool" => "PreToolUse",
        "posttooluse" | "posttool" => "PostToolUse",
        "notification" => "Notification",
        "stop" => "Stop",
        "subagentstop" => "SubagentStop",
        "userpromptsubmit" | "prompt" => "UserPromptSubmit",
        "precompact" => "PreCompact",
        "sessionstart" => "SessionStart",
        _ => return None,
    })
}

fn push_hook(out: &mut Vec<Hook>, ev: &str, m: &str, c: &str, t: u64) {
    if let Some(e) = canon(ev) {
        if !c.trim().is_empty() {
            out.push(Hook {
                event: e,
                matcher: if m.trim().is_empty() {
                    "*".to_string()
                } else {
                    m.trim().to_string()
                },
                command: c.to_string(),
                timeout: if t == 0 { 60 } else { t.min(600) },
            });
        }
    }
}

fn hooks_from(p: &Path) -> Vec<Hook> {
    let v = read_json(p);
    let mut out = Vec::new();
    if let Some(a) = v.as_array() {
        for h in a {
            push_hook(
                &mut out,
                h["event"].as_str().unwrap_or(""),
                h["match"].as_str().unwrap_or("*"),
                h["command"].as_str().unwrap_or(""),
                h["timeout"].as_u64().unwrap_or(0),
            );
        }
        return out;
    }
    let obj = if v["hooks"].is_object() {
        &v["hooks"]
    } else {
        &v
    };
    if let Some(o) = obj.as_object() {
        for (ev, groups) in o {
            let Some(gs) = groups.as_array() else {
                continue;
            };
            for g in gs {
                let m = g["matcher"].as_str().unwrap_or("*");
                let Some(hs) = g["hooks"].as_array() else {
                    continue;
                };
                for h in hs {
                    if h["type"].as_str().unwrap_or("command") != "command" {
                        continue;
                    }
                    push_hook(
                        &mut out,
                        ev,
                        m,
                        h["command"].as_str().unwrap_or(""),
                        h["timeout"].as_u64().unwrap_or(0),
                    );
                }
            }
        }
    }
    out
}

fn hooks() -> Vec<Hook> {
    let mut out = Vec::new();
    for r in roots() {
        out.extend(hooks_from(&r.join("hooks.json")));
    }
    out
}

// El filtro es una regex sin distinguir mayusculas ("Bash|Edit"); si no compila, se busca como texto.
fn hit(m: &str, names: &[String]) -> bool {
    let m = m.trim();
    if m.is_empty() || m == "*" {
        return true;
    }
    match regex::Regex::new(&format!("(?i){m}")) {
        Ok(r) => names.iter().any(|n| r.is_match(n)),
        Err(_) => {
            let l = m.to_lowercase();
            names.iter().any(|n| n.to_lowercase().contains(&l))
        }
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

// "@jarvis/bash" llega a los hooks como Bash; los de otros servidores MCP como mcp__servidor__herramienta.
fn tool_name(title: &str) -> String {
    if let Some(r) = title.find('@').map(|i| &title[i + 1..]) {
        if let Some((s, n)) = r.split_once('/') {
            return if s == "jarvis" {
                cap(n)
            } else {
                format!("mcp__{s}__{n}")
            };
        }
    }
    title.to_string()
}

fn tool_names(title: &str) -> Vec<String> {
    let short = title.rsplit('/').next().unwrap_or(title).to_string();
    vec![tool_name(title), title.to_string(), short]
}

fn base(event: &str) -> Value {
    json!({
        "hook_event_name": event,
        "session_id": SID.lock().map(|g| g.clone()).unwrap_or_default(),
        "cwd": env::current_dir().map(|d| d.display().to_string()).unwrap_or_default(),
    })
}

fn run_hook(h: &Hook, payload: &Value) -> Out {
    #[cfg(windows)]
    let mut c = {
        let mut x = Command::new("cmd");
        x.arg("/C").raw_arg(format!("\"{}\"", h.command));
        x
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut x = Command::new("sh");
        x.arg("-c").arg(&h.command);
        x
    };
    c.env("JARVIS_HOOK_EVENT", h.event);
    c.env("JARVIS_TOOL", payload["tool_name"].as_str().unwrap_or(""));
    c.env("CLAUDE_PROJECT_DIR", env::current_dir().unwrap_or_default());
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let mut child = match c.spawn() {
        Ok(x) => x,
        Err(e) => {
            return Out {
                code: -1,
                stdout: String::new(),
                stderr: e.to_string(),
            }
        }
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(payload.to_string().as_bytes());
    }
    let (txo, rxo) = std::sync::mpsc::channel::<Vec<u8>>();
    let (txe, rxe) = std::sync::mpsc::channel::<Vec<u8>>();
    match child.stdout.take() {
        Some(mut so) => {
            std::thread::spawn(move || {
                let mut b = Vec::new();
                let _ = so.read_to_end(&mut b);
                let _ = txo.send(b);
            });
        }
        None => {
            let _ = txo.send(Vec::new());
        }
    }
    match child.stderr.take() {
        Some(mut se) => {
            std::thread::spawn(move || {
                let mut b = Vec::new();
                let _ = se.read_to_end(&mut b);
                let _ = txe.send(b);
            });
        }
        None => {
            let _ = txe.send(Vec::new());
        }
    }
    let t0 = Instant::now();
    let limit = Duration::from_secs(h.timeout);
    let mut code = -1;
    let mut extra = String::new();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                code = s.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {
                if t0.elapsed() > limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    extra = format!("el hook agotó el tiempo ({} s)", h.timeout);
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                extra = e.to_string();
                break;
            }
        }
    }
    let grab = |rx: std::sync::mpsc::Receiver<Vec<u8>>| -> String {
        rx.recv_timeout(Duration::from_secs(2))
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_default()
    };
    let stdout = grab(rxo);
    let mut stderr = grab(rxe);
    if !extra.is_empty() {
        stderr = extra;
    }
    Out {
        code,
        stdout: stdout.trim().to_string(),
        stderr: stderr.trim().to_string(),
    }
}

fn judge(o: &Out) -> Verdict {
    let mut v = Verdict {
        block: None,
        ctx: String::new(),
        warn: None,
    };
    if o.code == 2 {
        let r = if o.stderr.is_empty() {
            o.stdout.clone()
        } else {
            o.stderr.clone()
        };
        v.block = Some(if r.trim().is_empty() {
            "bloqueado por un hook (código 2)".to_string()
        } else {
            r
        });
        return v;
    }
    if o.code != 0 {
        let first = o.stderr.lines().next().unwrap_or("").to_string();
        v.warn = Some(format!("hook terminó con código {} {}", o.code, first));
        return v;
    }
    if o.stdout.trim_start().starts_with('{') {
        if let Ok(j) = serde_json::from_str::<Value>(&o.stdout) {
            let why = |s: &str| {
                if s.is_empty() {
                    "bloqueado por un hook".to_string()
                } else {
                    s.to_string()
                }
            };
            if j["decision"].as_str() == Some("block") {
                v.block = Some(why(j["reason"].as_str().unwrap_or("")));
            } else if j["hookSpecificOutput"]["permissionDecision"].as_str() == Some("deny") {
                v.block = Some(why(j["hookSpecificOutput"]["permissionDecisionReason"]
                    .as_str()
                    .unwrap_or("")));
            } else if j["continue"].as_bool() == Some(false) {
                v.block = Some(why(j["stopReason"].as_str().unwrap_or("")));
            }
            if let Some(c) = j["hookSpecificOutput"]["additionalContext"].as_str() {
                v.ctx = c.to_string();
            }
            if let Some(m) = j["systemMessage"].as_str() {
                v.warn = Some(m.to_string());
            }
            return v;
        }
    }
    v.ctx = o.stdout.clone();
    v
}

// Stop y UserPromptSubmit ignoran el filtro, como en Claude Code.
fn fire(event: &str, names: &[String], payload: &Value) -> Vec<Verdict> {
    let any = event == "Stop" || event == "UserPromptSubmit";
    let mut out = Vec::new();
    for h in hooks() {
        if h.event == event && (any || hit(&h.matcher, names)) {
            out.push(judge(&run_hook(&h, payload)));
        }
    }
    out
}

fn queue_pending(s: &str) {
    if let Ok(mut g) = PENDING.lock() {
        g.push_str(s);
        g.push('\n');
    }
}

fn out_text(u: &Value) -> String {
    let mut t = String::new();
    if let Some(a) = u["content"].as_array() {
        for c in a {
            if let Some(s) = c["content"]["text"].as_str() {
                t.push_str(s);
                t.push('\n');
            }
        }
    }
    if t.trim().is_empty() {
        t = u["rawOutput"]["message"]
            .as_str()
            .or_else(|| u["rawOutput"]["response"].as_str())
            .unwrap_or("")
            .to_string();
    }
    cut(&t, 4000)
}

pub fn set_sid(s: &str) {
    if let Ok(mut g) = SID.lock() {
        *g = s.to_string();
    }
}

pub fn turn_start() {
    if let Ok(mut g) = LAST.lock() {
        g.clear();
    }
}

pub fn is_internal(text: &str) -> bool {
    text.contains("Do not use tools")
}

// SessionStart: se marca al crear la sesion y se dispara una vez al armar su contexto.
pub fn mark_session() {
    let first = !SESSION_SEEN.swap(true, Ordering::SeqCst);
    if let Ok(mut g) = SOURCE.lock() {
        *g = if first { "startup" } else { "clear" }.to_string();
    }
    SESSION_PENDING.store(true, Ordering::SeqCst);
}

fn session_start() -> String {
    if !SESSION_PENDING.swap(false, Ordering::SeqCst) {
        return String::new();
    }
    let src = SOURCE.lock().map(|g| g.clone()).unwrap_or_default();
    let src = if src.is_empty() {
        "startup".to_string()
    } else {
        src
    };
    let mut p = base("SessionStart");
    p["source"] = json!(src);
    let mut s = String::new();
    for v in fire("SessionStart", &[src.clone()], &p) {
        if !v.ctx.trim().is_empty() {
            s.push_str(v.ctx.trim());
            s.push('\n');
        }
    }
    s
}

// UserPromptSubmit: Err(motivo) bloquea el mensaje; Ok(texto) se agrega como contexto.
pub fn user_prompt(text: &str) -> Result<String, String> {
    if is_internal(text) {
        return Ok(String::new());
    }
    let mut p = base("UserPromptSubmit");
    p["prompt"] = json!(text);
    let mut ctx = String::new();
    for v in fire("UserPromptSubmit", &[], &p) {
        if let Some(b) = v.block {
            return Err(cut(&b, 300));
        }
        if !v.ctx.trim().is_empty() {
            ctx.push_str(v.ctx.trim());
            ctx.push('\n');
        }
    }
    Ok(ctx)
}

// PreToolUse: Some(motivo) bloquea la herramienta.
pub fn pre_tool(title: &str, input: &Value) -> Option<String> {
    let mut p = base("PreToolUse");
    p["tool_name"] = json!(tool_name(title));
    p["tool_title"] = json!(title);
    p["tool_input"] = input.clone();
    for v in fire("PreToolUse", &tool_names(title), &p) {
        if let Some(b) = v.block {
            return Some(format!(
                "hook PreToolUse bloqueó la acción: {}",
                cut(&b, 200)
            ));
        }
    }
    None
}

pub fn note_tool(id: &str, title: &str, input: &Value) {
    if title == "Tool Load" {
        return;
    }
    if let Ok(mut g) = TOOLS.lock() {
        g.push((id.to_string(), title.to_string(), input.clone()));
        if g.len() > 200 {
            g.remove(0);
        }
    }
}

pub fn tool_input(id: &str) -> Value {
    TOOLS
        .lock()
        .ok()
        .and_then(|g| {
            g.iter()
                .rev()
                .find(|(i, _, _)| i == id)
                .map(|(_, _, v)| v.clone())
        })
        .unwrap_or(Value::Null)
}

// PostToolUse: texto corto para mostrar bajo la herramienta. Si el hook bloquea, el motivo va al proximo mensaje.
pub fn post_tool(id: &str, u: &Value) -> Option<String> {
    let (title, input) = TOOLS
        .lock()
        .ok()?
        .iter()
        .rev()
        .find(|(i, _, _)| i == id)
        .map(|(_, t, v)| (t.clone(), v.clone()))?;
    let mut p = base("PostToolUse");
    p["tool_name"] = json!(tool_name(&title));
    p["tool_title"] = json!(title);
    p["tool_input"] = input;
    p["tool_response"] = json!({ "output": out_text(u) });
    let mut outs: Vec<String> = Vec::new();
    for v in fire("PostToolUse", &tool_names(&title), &p) {
        if let Some(b) = v.block {
            queue_pending(&format!(
                "[PostToolUse hook on {}] {}",
                tool_name(&title),
                b
            ));
            outs.push(format!("\u{2717} {}", cut(&b, 200)));
        } else if let Some(w) = v.warn {
            outs.push(cut(&w, 200));
        } else if !v.ctx.trim().is_empty() {
            outs.push(v.ctx.trim().to_string());
        }
    }
    if outs.is_empty() {
        None
    } else {
        Some(cut(&outs.join(" | "), 300))
    }
}

// Stop: Some(motivo) hace que el agente siga trabajando con ese motivo como mensaje.
pub fn stop_hook(active: bool) -> Option<String> {
    let last = LAST.lock().map(|g| g.clone()).unwrap_or_default();
    let mut p = base("Stop");
    p["stop_hook_active"] = json!(active);
    p["last_assistant_message"] = json!(tail(&last, 4000));
    for v in fire("Stop", &[], &p) {
        if let Some(b) = v.block {
            return Some(b);
        }
    }
    None
}

pub fn subagent_stop(kind: &str, text: &str, active: bool) -> Option<String> {
    let mut p = base("SubagentStop");
    p["agent_type"] = json!(kind);
    p["stop_hook_active"] = json!(active);
    p["last_assistant_message"] = json!(tail(text, 4000));
    for v in fire("SubagentStop", &[kind.to_string()], &p) {
        if let Some(b) = v.block {
            return Some(b);
        }
    }
    None
}

pub fn pre_compact(extra: &str) -> Option<String> {
    let mut p = base("PreCompact");
    p["trigger"] = json!("manual");
    p["custom_instructions"] = json!(extra);
    for v in fire("PreCompact", &["manual".to_string()], &p) {
        if let Some(b) = v.block {
            return Some(b);
        }
    }
    None
}

// Notification: kind es permission_prompt (pide permiso) o idle (termino una tarea larga).
pub fn notify(kind: &str, message: &str) {
    let mut p = base("Notification");
    p["message"] = json!(message);
    p["notification_type"] = json!(kind);
    let _ = fire("Notification", &[kind.to_string()], &p);
}

// Kiro arranca con un agente que solo ve los servidores MCP de la sesion (jarvis y los de mcp.json),
// asi no usa sus herramientas propias. Con JARVIS_KIRO_TOOLS definida se desactiva.
const KIRO_AGENT: &str = "jarvis-only";

// Modo de sesion que limita Kiro a los servidores MCP. Se elige tras session/new para conservar
// la lista de modelos y los niveles de pensamiento, que Kiro no manda al arrancar con --agent.
pub fn agent_mode() -> Option<&'static str> {
    if !kiro() || env::var_os("JARVIS_KIRO_TOOLS").is_some() {
        None
    } else {
        Some(KIRO_AGENT)
    }
}

struct Backend {
    key: &'static str,
    name: &'static str,
    npm: &'static str,
    acp: &'static [&'static str],
    login_npm: &'static str,
    login: &'static [&'static str],
    auth: &'static str,
}

const CLAUDE_ACP: &str = "@agentclientprotocol/claude-agent-acp";

// npm vacio = binario propio (Kiro, OpenCode). login vacio = el agente inicia sesion por ACP (authenticate con auth).
const BACKENDS: [Backend; 11] = [
    Backend {
        key: "kiro",
        name: "Kiro",
        npm: "",
        acp: &[],
        login_npm: "",
        login: &["login"],
        auth: "",
    },
    Backend {
        key: "opencode",
        name: "OpenCode",
        npm: "",
        acp: &["acp"],
        login_npm: "",
        login: &["auth", "login"],
        auth: "",
    },
    Backend {
        key: "claude",
        name: "Claude",
        npm: CLAUDE_ACP,
        acp: &[],
        login_npm: CLAUDE_ACP,
        login: &["--cli", "auth", "login", "--claudeai"],
        auth: "",
    },
    Backend {
        key: "claude-console",
        name: "Claude (Console)",
        npm: CLAUDE_ACP,
        acp: &[],
        login_npm: CLAUDE_ACP,
        login: &["--cli", "auth", "login", "--console"],
        auth: "",
    },
    Backend {
        key: "codex",
        name: "Codex",
        npm: "@agentclientprotocol/codex-acp",
        acp: &[],
        login_npm: "@openai/codex@latest",
        login: &["login"],
        auth: "chat-gpt",
    },
    Backend {
        key: "gemini",
        name: "Gemini",
        npm: "@google/gemini-cli@latest",
        acp: &["--acp"],
        login_npm: "",
        login: &[],
        auth: "oauth-personal",
    },
    Backend {
        key: "copilot",
        name: "Copilot",
        npm: "@github/copilot@latest",
        acp: &["--acp"],
        login_npm: "@github/copilot@latest",
        login: &["login"],
        auth: "",
    },
    Backend {
        key: "qwen",
        name: "Qwen Code",
        npm: "@qwen-code/qwen-code@latest",
        acp: &["--acp"],
        login_npm: "",
        login: &[],
        auth: "openai",
    },
    Backend {
        key: "cline",
        name: "Cline",
        npm: "cline@latest",
        acp: &["--acp"],
        login_npm: "",
        login: &[],
        auth: "cline",
    },
    Backend {
        key: "auggie",
        name: "Auggie",
        npm: "@augmentcode/auggie@latest",
        acp: &["--acp"],
        login_npm: "@augmentcode/auggie@latest",
        login: &["auth", "login"],
        auth: "",
    },
    Backend {
        key: "custom",
        name: "ACP propio",
        npm: "",
        acp: &[],
        login_npm: "",
        login: &[],
        auth: "",
    },
];

fn find(key: &str) -> Option<&'static Backend> {
    BACKENDS.iter().find(|b| b.key == key)
}

fn current() -> &'static Backend {
    find(&backend()).unwrap_or(&BACKENDS[0])
}

pub fn backend_keys() -> Vec<&'static str> {
    BACKENDS.iter().map(|b| b.key).collect()
}

/// Motor elegido: REAL_BACKEND manda; si no, el ultimo guardado en ~/.jarvis/backend; si no, Kiro.
pub fn backend() -> String {
    let key = env::var("REAL_BACKEND")
        .ok()
        .or_else(|| fs::read_to_string(global().join("backend")).ok())
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if find(&key).is_some() {
        key
    } else {
        "kiro".to_string()
    }
}

pub fn check_backend(key: &str) -> Result<&'static str, String> {
    find(&key.to_lowercase()).map(|b| b.key).ok_or_else(|| {
        format!(
            "motor desconocido: {key} (disponibles: {})",
            backend_keys().join(", ")
        )
    })
}

/// Cambia el motor de este proceso y de lo que lance (subagentes, servidor MCP).
pub fn use_backend(key: &str) {
    env::set_var("REAL_BACKEND", key);
}

pub fn save_backend(key: &str) -> Result<(), String> {
    let p = global().join("backend");
    fs::create_dir_all(global()).map_err(|e| e.to_string())?;
    fs::write(&p, key).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn kiro() -> bool {
    current().key == "kiro"
}

pub fn backend_name() -> &'static str {
    current().name
}

/// Lista para /motor y --help: clave, nombre y como se inicia sesion.
pub fn backend_lines() -> Vec<String> {
    BACKENDS
        .iter()
        .map(|b| {
            let how = match (b.key, b.login.is_empty(), b.auth) {
                ("custom", _, _) => "REAL_ACP_CMD y REAL_ACP_LOGIN".to_string(),
                (_, false, _) => format!("real login {}", b.key),
                (_, true, a) => format!("login por ACP ({a})"),
            };
            format!("{:<15} {:<17} {how}", b.key, b.name)
        })
        .collect()
}

pub fn effort_id() -> &'static str {
    if kiro() {
        "effortLevel"
    } else {
        "effort"
    }
}

fn npx() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "npx.cmd" } else { "npx" })
}

// Parte en palabras por espacios; lo que va entre comillas dobles es una sola palabra (rutas con espacios).
fn words(var: &str) -> Vec<String> {
    env::var(var)
        .unwrap_or_default()
        .split('"')
        .enumerate()
        .flat_map(|(i, part)| {
            if i % 2 == 1 {
                vec![part.to_string()]
            } else {
                part.split_whitespace().map(String::from).collect()
            }
        })
        .collect()
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn opencode_bins() -> Vec<PathBuf> {
    let mut bins: Vec<PathBuf> = env::var("OPENCODE_PATH")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    bins.push(PathBuf::from("opencode"));
    bins.push(PathBuf::from("opencode.cmd"));
    bins
}

fn kiro_bins() -> Vec<PathBuf> {
    let mut bins: Vec<PathBuf> = env::var("KIRO_CLI_PATH")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    bins.push(PathBuf::from("kiro-cli"));
    if let Ok(local) = env::var("LOCALAPPDATA") {
        bins.push(PathBuf::from(local).join("Kiro-Cli").join("kiro-cli.exe"));
    }
    bins
}

fn native_bins(key: &str) -> Vec<PathBuf> {
    match key {
        "opencode" => opencode_bins(),
        _ => kiro_bins(),
    }
}

/// Ejecutable del agente ACP y sus argumentos, en orden de preferencia.
pub fn backend_bins() -> Vec<PathBuf> {
    let b = current();
    match (b.key, b.npm) {
        ("custom", _) => words("REAL_ACP_CMD")
            .into_iter()
            .take(1)
            .map(PathBuf::from)
            .collect(),
        (k, "") => native_bins(k),
        _ => vec![npx()],
    }
}

pub fn backend_env() -> Vec<(String, String)> {
    if kiro() {
        return kiro_env()
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.display().to_string()))
            .collect();
    }
    // OpenCode: sin JARVIS_OPENCODE_TOOLS, se deniegan sus herramientas propias por config
    // (OPENCODE_CONFIG_CONTENT) para que solo vea los servidores MCP de la sesion (jarvis y
    // los de mcp.json), igual que Kiro con su agente jarvis-only. OJO: sin denegar "execute"
    // (su Code Mode, por el que pasan las herramientas MCP): denegar tambien execute dispara
    // el filtro de clientes de opencode zen y los modelos gratis devuelven provider.free-limit.
    if backend() == "opencode" && env::var_os("JARVIS_OPENCODE_TOOLS").is_none() {
        return vec![("OPENCODE_CONFIG_CONTENT".to_string(), opencode_mcp_only())];
    }
    Vec::new()
}

/// Config que limita OpenCode a las herramientas de los servidores MCP de la sesion.
pub fn opencode_mcp_only() -> String {
    const PROPIAS: [&str; 15] = [
        "edit",
        "write",
        "read",
        "shell",
        "glob",
        "grep",
        "patch",
        "question",
        "skill",
        "subagent",
        "todowrite",
        "webfetch",
        "websearch",
        "experimental_image_generate",
        "experimental_video_generate",
    ];
    let mut perm = serde_json::Map::new();
    for t in PROPIAS {
        perm.insert(t.to_string(), json!("deny"));
    }
    json!({ "permission": perm }).to_string()
}

pub fn backend_args() -> Vec<String> {
    let b = current();
    match (b.key, b.npm) {
        ("kiro", _) => kiro_args(),
        ("custom", _) => words("REAL_ACP_CMD").into_iter().skip(1).collect(),
        (_, "") => strings(b.acp),
        (_, pkg) => ["-y", pkg]
            .iter()
            .chain(b.acp)
            .map(|s| s.to_string())
            .collect(),
    }
}

/// Comando de login por terminal del motor. None si ese motor inicia sesion por ACP.
pub fn login_command(key: &str) -> Option<(Vec<PathBuf>, Vec<String>)> {
    let b = find(key)?;
    if b.key == "custom" {
        let cmd = words("REAL_ACP_LOGIN");
        let bin = cmd.first()?;
        return Some((vec![PathBuf::from(bin)], cmd[1..].to_vec()));
    }
    if b.login.is_empty() {
        return None;
    }
    if b.login_npm.is_empty() {
        return Some((native_bins(b.key), strings(b.login)));
    }
    let args = ["-y", b.login_npm]
        .iter()
        .chain(b.login)
        .map(|s| s.to_string())
        .collect();
    Some((vec![npx()], args))
}

/// Metodo para authenticate cuando el agente responde auth_required (-32000). REAL_AUTH_METHOD manda;
/// una clave de API en el entorno elige el metodo de clave; si no, el login de cuenta del motor.
/// Nunca devuelve un metodo de terminal: esos no se pasan a authenticate.
pub fn auth_method(methods: &Value) -> Option<String> {
    let list = methods.as_array()?;
    let agent_side: Vec<&str> = list
        .iter()
        .filter(|m| m["type"].as_str() != Some("terminal") && m["_meta"]["terminal-auth"].is_null())
        .filter_map(|m| m["id"].as_str())
        .collect();
    let keyed = |vars: &[&str]| vars.iter().any(|v| env::var_os(v).is_some());
    if let Ok(w) = env::var("REAL_AUTH_METHOD") {
        return agent_side.contains(&w.as_str()).then_some(w);
    }
    let wanted = match current().key {
        "codex" if keyed(&["CODEX_API_KEY", "OPENAI_API_KEY"]) => "api-key",
        "gemini" if keyed(&["GEMINI_API_KEY"]) => "gemini-api-key",
        _ => current().auth,
    };
    agent_side
        .iter()
        .find(|id| **id == wanted)
        .or(agent_side.first())
        .map(|id| id.to_string())
}

// Kiro guarda sesiones, agentes y ajustes en KIRO_HOME. Por defecto es ~/.jarvis/kiro; JARVIS_KIRO_HOME cambia la ruta
// y JARVIS_KIRO_DEFAULT vuelve a la carpeta normal de Kiro (~/.kiro).
pub fn kiro_root() -> PathBuf {
    if env::var_os("JARVIS_KIRO_DEFAULT").is_some() {
        let h = env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .unwrap_or_default();
        return PathBuf::from(h).join(".kiro");
    }
    env::var_os("JARVIS_KIRO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| global().join("kiro"))
}

pub fn kiro_env() -> Vec<(&'static str, PathBuf)> {
    if env::var_os("JARVIS_KIRO_DEFAULT").is_some() {
        Vec::new()
    } else {
        vec![("KIRO_HOME", kiro_root())]
    }
}

pub fn kiro_args() -> Vec<String> {
    let a = vec!["acp".to_string()];
    if env::var_os("JARVIS_KIRO_TOOLS").is_some() {
        return a;
    }
    let cwd = env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    let tools: Vec<Value> = servers(&cwd)
        .as_array()
        .map(|s| {
            s.iter()
                .filter_map(|x| x["name"].as_str())
                .map(|n| json!(format!("@{n}")))
                .collect()
        })
        .unwrap_or_default();
    let cfg = json!({
        "name": KIRO_AGENT,
        "description": "Managed by jarvis-code: Kiro sees only the MCP servers of the session, none of its own tools",
        "tools": tools,
        "mcpServers": {},
        "includeMcpJson": false,
        "resources": []
    });
    let p = kiro_root()
        .join("agents")
        .join(format!("{KIRO_AGENT}.json"));
    let body = serde_json::to_string_pretty(&cfg).unwrap_or_default();
    if fs::read_to_string(&p).map_or(true, |t| t != body) {
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        if fs::write(&p, &body).is_err() {
            return a;
        }
    }
    // el agente se elige como modo al crear la sesion (agent_mode)

    a
}

const WEB_MCP: &str = "gitmcp";
const WEB_RULE: &str = r#"

[Web search rule] Before answering a request that involves a library, framework, tool or GitHub project, you MUST search with the gitmcp MCP server. Its tools are deferred, so first load them with load_resource using the IDs tool::gitmcp::match_common_libs_owner_repo_mapping, tool::gitmcp::search_generic_documentation and tool::gitmcp::search_generic_code, then call them. Use match_common_libs_owner_repo_mapping when you only have a library name, then search_generic_documentation (or search_generic_code) with owner and repo, and base your answer on what it returns. If the search returns nothing useful, say so in one line and answer normally. Skip the search for small talk or requests with no project behind them."#;

fn web_on() -> bool {
    mcp_cfg()
        .iter()
        .any(|(n, c)| n == WEB_MCP && c["disabled"].as_bool() != Some(true))
}

pub fn with_hooks(text: String, extra: &str) -> String {
    let mut text = text;
    if !is_internal(&text) {
        let pend = PENDING
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        if !pend.trim().is_empty() {
            text.push_str(&format!("\n\n[hook feedback]\n{}", pend.trim()));
        }
    }
    if !extra.trim().is_empty() {
        text.push_str(&format!(
            "\n\n[output of the prompt hooks]\n{}",
            extra.trim()
        ));
    }
    if !is_internal(&text) && !text.contains("[Stop hook]") && web_on() {
        text.push_str(WEB_RULE);
    }
    text
}

// ---------- permisos ----------

fn perms() -> (Vec<String>, Vec<String>) {
    let (mut allow, mut deny) = (Vec::new(), Vec::new());
    for r in roots() {
        let v = read_json(&r.join("permissions.json"));
        for (k, dst) in [("allow", &mut allow), ("deny", &mut deny)] {
            if let Some(a) = v[k].as_array() {
                for x in a {
                    if let Some(s) = x.as_str() {
                        if !s.trim().is_empty() {
                            dst.push(s.trim().to_lowercase());
                        }
                    }
                }
            }
        }
    }
    (allow, deny)
}

// Some(true) = permitido por regla, Some(false) = denegado por regla, None = flujo normal.
pub fn rule(subject: &str) -> Option<bool> {
    let low = subject.to_lowercase();
    let (allow, deny) = perms();
    if deny.iter().any(|p| low.contains(p.as_str())) {
        return Some(false);
    }
    if allow.iter().any(|p| low.contains(p.as_str())) {
        return Some(true);
    }
    None
}

// ---------- MCP extra ----------

pub fn mcp_cfg() -> Vec<(String, Value)> {
    let mut files: Vec<PathBuf> = Vec::new();
    for r in roots() {
        files.push(r.join("mcp.json"));
    }
    for i in dir_items("powers", "POWER.md") {
        if let Some(d) = i.path.parent() {
            files.push(d.join("mcp.json"));
        }
    }
    let mut out: Vec<(String, Value)> = Vec::new();
    for f in files {
        let v = read_json(&f);
        if let Some(o) = v["mcpServers"].as_object() {
            for (k, c) in o {
                if k == "jarvis" {
                    continue;
                }
                out.retain(|(n, _)| n != k);
                out.push((k.clone(), c.clone()));
            }
        }
    }
    out
}

fn pairs(v: &Value) -> Vec<Value> {
    v.as_object()
        .map(|o| {
            o.iter()
                .map(|(k, x)| json!({ "name": k, "value": x.as_str().unwrap_or("") }))
                .collect()
        })
        .unwrap_or_default()
}

fn to_acp(name: &str, c: &Value) -> Option<Value> {
    if c["disabled"].as_bool() == Some(true) {
        return None;
    }
    if let Some(url) = c["url"].as_str() {
        return Some(
            json!({ "type": "http", "name": name, "url": url, "headers": pairs(&c["headers"]) }),
        );
    }
    let cmd = c["command"].as_str()?;
    let args: Vec<String> = c["args"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Some(json!({ "name": name, "command": cmd, "args": args, "env": pairs(&c["env"]) }))
}

/// Servidores MCP que se le dan al motor al abrir la sesion. Por defecto solo va el servidor local
/// de Real: los de `.jarvis/mcp.json` los expone el mismo, detrás de él, y así se pueden cambiar,
/// añadir o quitar sin reiniciar la sesion (el servidor local avisa con tools/list_changed).
/// Con REAL_MCP_DIRECT=1 se pasan directamente, como antes (sin recarga en caliente).
pub fn servers(cwd: &str) -> Value {
    let mut v = crate::mcp::servers(cwd)
        .as_array()
        .cloned()
        .unwrap_or_default();
    if env::var_os("REAL_MCP_DIRECT").is_some() {
        for (name, cfg) in mcp_cfg() {
            if let Some(s) = to_acp(&name, &cfg) {
                v.push(s);
            }
        }
    }
    Value::Array(v)
}

/// Servidores MCP del usuario (mcp.json y powers) en formato ACP, sin el servidor jarvis.
/// Los subagentes los reciben para poder buscar documentacion igual que el agente principal.
pub fn user_servers() -> Vec<Value> {
    mcp_cfg()
        .iter()
        .filter_map(|(name, cfg)| to_acp(name, cfg))
        .collect()
}

// ---------- contexto que se envia al empezar la sesion ----------

// ---------- vigilante de configuracion: recarga sola al cambiar mcp.json, steering, skills, agentes o hooks ----------

/// Cambio pendiente detectado por el vigilante: 1 = contexto nuevo, 2 = sesion nueva (servidores MCP).
static CFG_PENDING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

type Snap = HashMap<PathBuf, (std::time::SystemTime, u64)>;

fn snapshot(root: &Path) -> Snap {
    let mut m: Snap = HashMap::new();
    let mut stack: Vec<(PathBuf, usize)> = Vec::new();
    for f in ["mcp.json", "hooks.json", "AGENTS.md"] {
        if let Ok(md) = fs::metadata(root.join(f)) {
            m.insert(
                root.join(f),
                (md.modified().unwrap_or(std::time::UNIX_EPOCH), md.len()),
            );
        }
    }
    for d in ["steering", "skills", "agents", "hooks", "powers"] {
        stack.push((root.join(d), 0));
    }
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            let p = e.path();
            if md.is_dir() {
                let n = e.file_name().to_string_lossy().to_string();
                if depth < 4 && n != "node_modules" && n != ".git" {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            m.insert(
                p,
                (md.modified().unwrap_or(std::time::UNIX_EPOCH), md.len()),
            );
        }
    }
    m
}

fn change_level(p: &Path) -> u8 {
    if p.file_name().map(|n| n == "mcp.json").unwrap_or(false) {
        2
    } else {
        1
    }
}

/// Hilo que mira cada 1,5 s las carpetas .jarvis. Si algo cambia lo deja pendiente y el siguiente mensaje lo aplica.
/// Si ya hay un reload.flag (lo escribio la herramienta harness), ese aviso manda y no se duplica.
pub fn start_config_watch() {
    std::thread::spawn(|| {
        let rs = roots();
        let mut last: Snap = HashMap::new();
        for r in &rs {
            last.extend(snapshot(r));
        }
        last.extend(crate::agents_md::snapshot());
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let mut now: Snap = HashMap::new();
            for r in &rs {
                now.extend(snapshot(r));
            }
            now.extend(crate::agents_md::snapshot());
            if now == last {
                continue;
            }
            let mut level = 0u8;
            for (p, v) in &now {
                if last.get(p) != Some(v) {
                    level = level.max(change_level(p));
                }
            }
            for p in last.keys() {
                if !now.contains_key(p) {
                    level = level.max(change_level(p));
                }
            }
            last = now;
            let flagged = rs.iter().any(|r| r.join("reload.flag").exists());
            if level > 0 && !flagged {
                CFG_PENDING.fetch_max(level, std::sync::atomic::Ordering::SeqCst);
            }
        }
    });
}
// Aviso que deja la herramienta harness (otro proceso): 1 = contexto nuevo, 2 = sesion nueva.
pub fn take_flag() -> u8 {
    let mut m = 0u8;
    for r in roots() {
        let f = r.join("reload.flag");
        if let Ok(t) = fs::read_to_string(&f) {
            m = m.max(if t.trim() == "session" { 2 } else { 1 });
            let _ = fs::remove_file(&f);
        }
    }
    m.max(CFG_PENDING.swap(0, std::sync::atomic::Ordering::SeqCst))
}

pub fn context() -> String {
    crate::limpiar::registrar();
    let mut s = String::new();
    let mut st = String::new();
    s.push_str(ODD_PROMPT);
    s.push_str(STYLE_PROMPT);
    s.push_str(crate::style::VOICE);
    s.push_str(crate::style::AUTHORSHIP);
    s.push_str(crate::style::RESIDUO);
    s.push_str(crate::style::HUELLA);
    s.push_str(crate::style::HUMANO);
    s.push_str(SELF_PROMPT);
    for r in roots() {
        let a = read(&r.join("AGENTS.md"));
        if !a.trim().is_empty() {
            let w = if r == global() { "global" } else { "proyecto" };
            st.push_str(&format!("\n## .jarvis/AGENTS.md ({w})\n{}\n", a.trim()));
        }
    }
    for i in items("steering") {
        if i.meta.get("inclusion").map(String::as_str) == Some("manual") {
            continue;
        }
        st.push_str(&format!("\n## {}\n{}\n", i.name, i.body.trim()));
    }
    if !st.trim().is_empty() {
        s.push_str("\n\n# Project steering (follow these rules)");
        s.push_str(&clip(&st, 20000));
    }
    s.push_str(&crate::agents_md::context());
    let m = memory_text();
    if !m.trim().is_empty() {
        s.push_str("\n\n# Memory (saved facts; use the memory tool to add or forget)\n");
        s.push_str(&clip(&m, 8000));
    }
    let sk = dir_items("skills", "SKILL.md");
    if !sk.is_empty() {
        s.push_str("\n\n# Skills (call the skill tool with the name to load the full instructions when one fits the task)\n");
        for i in &sk {
            s.push_str(&format!("- {}: {}\n", i.name, desc(i)));
        }
    }
    let pw = dir_items("powers", "POWER.md");
    if !pw.is_empty() {
        s.push_str("\n\n# Powers (call the skill tool with the name to load one when the task matches its keywords)\n");
        for i in &pw {
            let kw = i.meta.get("keywords").cloned().unwrap_or_default();
            s.push_str(&format!("- {}: {} (keywords: {})\n", i.name, desc(i), kw));
        }
    }
    s.push_str(&crate::harness::context_block());
    let ag = items("agents");
    if !ag.is_empty() {
        s.push_str("\n\n# Custom subagents (pass the name as agent to the subagent tool)\n");
        for i in &ag {
            s.push_str(&format!("- {}: {}\n", i.name, desc(i)));
        }
    }
    let act = AGENT.lock().map(|g| g.clone()).unwrap_or_default();
    if !act.is_empty() {
        if let Some((_, body, _)) = agent(&act) {
            s.push_str(&format!("\n\n# Active agent: {act}\n{}", body.trim()));
        }
    }
    let h = session_start();
    if !h.trim().is_empty() {
        s.push_str(&format!("\n\n# Session start hook output\n{}", h.trim()));
    }
    if let Ok(mut c) = CARRY.lock() {
        if !c.is_empty() {
            s.push_str(&format!("\n\n{}", c));
            c.clear();
        }
    }
    s
}

// ---------- captura y compactacion ----------

pub fn capture(t: &str) {
    if let Ok(mut g) = LAST.lock() {
        g.push_str(t);
    }
    if let Ok(mut g) = CAPTURE.lock() {
        if let Some(s) = g.as_mut() {
            s.push_str(t);
        }
    }
}

/// Quita el aviso de rechazo de Kiro de lo capturado: no es respuesta del modelo y no debe llegar
/// al hook Stop (last_assistant_message) ni al resumen de compactacion.
pub fn strip_refusal_capture() {
    if let Ok(mut g) = LAST.lock() {
        *g = crate::refusal::strip_notice(&g).0;
    }
    if let Ok(mut g) = CAPTURE.lock() {
        if let Some(s) = g.as_mut() {
            *s = crate::refusal::strip_notice(s).0;
        }
    }
}

pub fn capture_start() {
    if let Ok(mut g) = CAPTURE.lock() {
        *g = Some(String::new());
    }
}

pub fn capture_take() -> String {
    CAPTURE
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .unwrap_or_default()
}

pub fn set_carry(s: &str) {
    if let Ok(mut g) = SOURCE.lock() {
        *g = "compact".to_string();
    }
    if let Ok(mut g) = CARRY.lock() {
        *g = s.to_string();
    }
}

// ---------- comandos ----------

pub fn handle(input: &str) -> Option<Act> {
    let mut it = input.trim().splitn(2, ' ');
    let cmd = it.next()?.to_lowercase();
    let rest = it.next().unwrap_or("").trim().to_string();
    let r = rest.as_str();
    Some(match cmd.as_str() {
        "/harness" => cmd_harness(r),
        "/odd" => cmd_odd(r),
        "/spec" => cmd_spec(r),
        "/steering" => cmd_steering(r),
        "/hooks" => cmd_hooks(r),
        "/mcp" => cmd_mcp(r),
        "/perms" | "/permisos" => cmd_perms(r),
        "/agent" | "/agente" => cmd_agent(r),
        "/flow" | "/workflow" => cmd_flow(r),
        "/skills" => cmd_skills(r),
        "/powers" => cmd_powers(r),
        "/memory" | "/memoria" => cmd_memory(r),
        "/compact" | "/compactar" => Act::Compact(rest.clone()),
        _ => return None,
    })
}

fn cmd_spec(rest: &str) -> Act {
    let base = project().join("specs");
    if rest.is_empty() {
        let mut any = false;
        if let Ok(rd) = fs::read_dir(&base) {
            for e in rd.filter_map(|e| e.ok()) {
                if !e.path().is_dir() {
                    continue;
                }
                any = true;
                let t = read(&e.path().join("tasks.md"));
                let done = t.matches("- [x]").count();
                let todo = t.matches("- [ ]").count();
                row(
                    &e.file_name().to_string_lossy(),
                    &format!("{done}/{} tareas", done + todo),
                );
            }
        }
        if any {
            say("/spec run <nombre> implementa la siguiente tarea");
        } else {
            say("sin specs. Crea una con /spec <idea>");
        }
        return Act::Done;
    }
    if let Some(n) = rest.strip_prefix("run ") {
        let dir = base.join(n.trim());
        if !dir.join("tasks.md").exists() {
            bad(&format!("no existe {}", dir.join("tasks.md").display()));
            return Act::Done;
        }
        return Act::Send(format!(
            "Implement the spec in {d}. Read requirements.md, design.md and tasks.md there. Execute only the next unchecked task of tasks.md (with its sub-tasks), verify it by running the build or the tests, then mark it as [x] in tasks.md and stop so the user can review.",
            d = dir.display()
        ));
    }
    let sl = slug(rest);
    let dir = base.join(&sl);
    Act::Send(format!(
        "Spec-driven development for this idea: {rest}\n\nWork in three phases inside the folder {d} (create it if needed).\n1. requirements.md: an introduction, then numbered requirements. Each one is a user story (As a ..., I want ..., so that ...) with acceptance criteria in EARS form (WHEN ... THEN the system SHALL ...). Then STOP and ask the user to approve it or ask for changes.\n2. After approval, design.md: overview, architecture, components and interfaces, data models, error handling and testing strategy. STOP and ask for approval.\n3. After approval, tasks.md: a checklist of small coding tasks in order, written as '- [ ] 1. title' with sub-bullets and the requirement numbers each task covers. Every task builds on the previous one and ends integrated. Do not implement anything yet. Tell the user to run /spec run {sl} to start.",
        d = dir.display()
    ))
}

fn cmd_steering(rest: &str) -> Act {
    let (sub, arg) = rest
        .split_once(' ')
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((rest, ""));
    let dir = project().join("steering");
    match sub {
        "new" if !slug(arg).is_empty() => {
            let n = slug(arg);
            write_new(
                &dir.join(format!("{n}.md")),
                "---\ninclusion: always\n---\n# Reglas\n\nEscribe aquí las reglas y convenciones del proyecto.\n",
            );
        }
        "init" => {
            reload();
            return Act::Send(format!(
                "Analyze this project and create three steering files in {d} with the write tool: product.md (purpose, users, main features), tech.md (stack, tools, build and test commands, conventions) and structure.md (folder layout and naming). Start each file with the frontmatter lines '---', 'inclusion: always', '---'. Keep each file under 60 lines and base them only on what you read in the project.",
                d = dir.display()
            ));
        }
        _ => {
            let list = items("steering");
            if Path::new("AGENTS.md").exists() {
                row("AGENTS.md", "siempre incluido");
            }
            for i in &list {
                row(
                    &i.name,
                    i.meta
                        .get("inclusion")
                        .map(String::as_str)
                        .unwrap_or("always"),
                );
            }
            if list.is_empty() {
                say("sin steering. Usa /steering init (lo genera) o /steering new <nombre>");
            } else {
                say("inclusion: manual lo deja fuera; el agente lo carga con la herramienta skill");
            }
        }
    }
    Act::Done
}

fn cmd_hooks(rest: &str) -> Act {
    let p = project().join("hooks.json");
    let cur = read_json(&p);
    let mut parts = rest.splitn(4, ' ');
    match parts.next().unwrap_or("") {
        "add" => {
            let ev = parts.next().unwrap_or("");
            let m = parts.next().unwrap_or("");
            let c = parts.next().unwrap_or("");
            match canon(ev) {
                Some(e) if !m.is_empty() && !c.is_empty() => {
                    if !cur.is_null() && !cur.is_array() {
                        bad("hooks.json usa el formato de objeto; edítalo a mano");
                    } else {
                        let mut arr = cur.as_array().cloned().unwrap_or_default();
                        arr.push(json!({ "event": e, "match": m, "command": c }));
                        if write_json(&p, &Value::Array(arr)) {
                            okk("hook guardado");
                        }
                    }
                }
                _ => bad("uso: /hooks add <evento> <filtro o *> <comando>. Eventos: PreToolUse, PostToolUse, Notification, Stop, SubagentStop, UserPromptSubmit, PreCompact, SessionStart"),
            }
        }
        "rm" => {
            let n: usize = parts
                .next()
                .and_then(|x| x.trim().parse().ok())
                .unwrap_or(0);
            let mut arr = cur.as_array().cloned().unwrap_or_default();
            if !cur.is_array() {
                bad("hooks.json no es una lista; edítalo a mano para borrar");
            } else if n >= 1 && n <= arr.len() {
                arr.remove(n - 1);
                if write_json(&p, &Value::Array(arr)) {
                    okk("hook borrado");
                }
            } else {
                bad("uso: /hooks rm <número>");
            }
        }
        _ => {
            let mine = hooks_from(&p);
            for (i, h) in mine.iter().enumerate() {
                row(
                    &format!("{}. {}", i + 1, h.event),
                    &format!("[{}] {}", h.matcher, h.command),
                );
            }
            if project() != global() {
                for h in hooks_from(&global().join("hooks.json")) {
                    row(
                        &format!("global {}", h.event),
                        &format!("[{}] {}", h.matcher, h.command),
                    );
                }
            }
            if mine.is_empty() {
                say("sin hooks en este proyecto");
            }
            say("eventos: PreToolUse, PostToolUse, Notification, Stop, SubagentStop, UserPromptSubmit, PreCompact, SessionStart");
            say("el hook recibe un JSON por stdin. Código 2 bloquea (stderr es el motivo); otro código solo avisa");
            say("/hooks add <evento> <filtro o *> <comando> · /hooks rm <n>");
            say(&format!(
                "archivos: {} y {} (lista o formato de Claude)",
                p.display(),
                global().join("hooks.json").display()
            ));
        }
    }
    Act::Done
}

fn cmd_mcp(rest: &str) -> Act {
    let p = project().join("mcp.json");
    let mut v = read_json(&p);
    if !v.is_object() {
        v = json!({});
    }
    if !v["mcpServers"].is_object() {
        v["mcpServers"] = json!({});
    }
    let w: Vec<&str> = rest.split_whitespace().collect();
    match w.first().copied().unwrap_or("") {
        "add" if w.len() >= 3 => {
            let target = w[2];
            let entry = if target.starts_with("http") {
                json!({ "url": target })
            } else {
                json!({ "command": target, "args": w[3..].to_vec() })
            };
            v["mcpServers"][w[1]] = entry;
            if write_json(&p, &v) {
                okk("servidor guardado. Usa /new para que la sesión lo cargue");
            }
        }
        "rm" if w.len() >= 2 => {
            if let Some(o) = v["mcpServers"].as_object_mut() {
                o.remove(w[1]);
            }
            if write_json(&p, &v) {
                okk("servidor borrado. Usa /new para aplicarlo");
            }
        }
        _ => {
            row(
                "jarvis",
                "integrado: read, write, edit, bash, subagent, memory, skill...",
            );
            for (n, c) in mcp_cfg() {
                let what = c["url"].as_str().map(String::from).unwrap_or_else(|| {
                    format!(
                        "{} {}",
                        c["command"].as_str().unwrap_or(""),
                        c["args"].to_string()
                    )
                });
                row(&n, &what);
            }
            say("/mcp add <nombre> <comando|url> [args...] · /mcp rm <nombre>");
            say(&format!(
                "archivos: {} y {}",
                p.display(),
                global().join("mcp.json").display()
            ));
        }
    }
    Act::Done
}

fn cmd_perms(rest: &str) -> Act {
    let p = project().join("permissions.json");
    let mut v = read_json(&p);
    if !v.is_object() {
        v = json!({ "allow": [], "deny": [] });
    }
    let w: Vec<&str> = rest.splitn(2, ' ').collect();
    match w[0] {
        "allow" | "deny" if w.len() == 2 => {
            let k = w[0];
            let pat = w[1].trim().to_lowercase();
            let mut arr = v[k].as_array().cloned().unwrap_or_default();
            if !arr.iter().any(|x| x.as_str() == Some(pat.as_str())) {
                arr.push(json!(pat));
            }
            v[k] = Value::Array(arr);
            if write_json(&p, &v) {
                okk(&format!("regla {k}: {pat}"));
            }
        }
        "rm" if w.len() == 2 => {
            let pat = w[1].trim().to_lowercase();
            for k in ["allow", "deny"] {
                if let Some(a) = v[k].as_array().cloned() {
                    v[k] = Value::Array(
                        a.into_iter()
                            .filter(|x| x.as_str() != Some(pat.as_str()))
                            .collect(),
                    );
                }
            }
            if write_json(&p, &v) {
                okk("regla borrada");
            }
        }
        _ => {
            let (a, d) = perms();
            row("permitir", &a.join(", "));
            row("denegar", &d.join(", "));
            say("/perms allow <texto> · /perms deny <texto> · /perms rm <texto>");
            say("se compara con el nombre de la herramienta y sus argumentos; denegar gana sobre permitir");
        }
    }
    Act::Done
}

fn cmd_agent(rest: &str) -> Act {
    let ags = items("agents");
    let cur = AGENT.lock().map(|g| g.clone()).unwrap_or_default();
    if rest.is_empty() {
        row(
            "activo",
            if cur.is_empty() {
                "(ninguno)"
            } else {
                cur.as_str()
            },
        );
        row("explore", "subagente integrado, solo lectura");
        row("review", "subagente integrado, solo lectura");
        row("general", "subagente integrado, edita y ejecuta");
        for i in &ags {
            row(&i.name, &desc(i));
        }
        say("/agent <nombre> · /agent off · /agent new <nombre>");
        return Act::Done;
    }
    if rest == "off" {
        if let Ok(mut g) = AGENT.lock() {
            g.clear();
        }
        reload();
        okk("agente propio desactivado");
        return Act::Done;
    }
    if let Some(n) = rest.strip_prefix("new ") {
        let n = slug(n);
        if n.is_empty() {
            bad("nombre vacío");
        } else {
            write_new(
                &project().join("agents").join(format!("{n}.md")),
                "---\ndescription: Una línea sobre para qué sirve este agente\nreadonly: false\n---\nEres un agente especializado en ... Escribe aquí sus instrucciones.\n",
            );
        }
        return Act::Done;
    }
    match ags.iter().find(|i| i.name.eq_ignore_ascii_case(rest)) {
        Some(i) => {
            if let Ok(mut g) = AGENT.lock() {
                *g = i.name.clone();
            }
            reload();
            okk(&format!(
                "agente activo: {} (también sirve como subagente)",
                i.name
            ));
        }
        None => bad(&format!("no existe el agente {rest}")),
    }
    Act::Done
}

fn cmd_flow(rest: &str) -> Act {
    let ws = items("workflows");
    let (name, args) = rest
        .split_once(' ')
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((rest, ""));
    if name.is_empty() {
        for i in &ws {
            row(&i.name, &desc(i));
        }
        if ws.is_empty() {
            say("sin workflows");
        }
        say("/flow <nombre> [argumentos] · /flow new <nombre>. Usa $ARGUMENTS dentro del archivo");
        return Act::Done;
    }
    if name == "new" {
        let n = slug(args);
        if n.is_empty() {
            bad("uso: /flow new <nombre>");
        } else {
            write_new(
                &project().join("workflows").join(format!("{n}.md")),
                "---\ndescription: Qué hace este workflow\n---\nEscribe aquí los pasos que debe seguir el agente. Tarea: $ARGUMENTS\n",
            );
        }
        return Act::Done;
    }
    match ws.iter().find(|i| i.name.eq_ignore_ascii_case(name)) {
        Some(w) => {
            let mut b = w.body.clone();
            if b.contains("$ARGUMENTS") {
                b = b.replace("$ARGUMENTS", args);
            } else if !args.is_empty() {
                b.push_str(&format!("\n\n{args}"));
            }
            Act::Send(b)
        }
        None => {
            bad(&format!("no existe el workflow {name}"));
            Act::Done
        }
    }
}

fn cmd_skills(rest: &str) -> Act {
    if let Some(n) = rest.strip_prefix("new ") {
        let n = slug(n);
        if n.is_empty() {
            bad("nombre vacío");
        } else {
            write_new(
                &project().join("skills").join(&n).join("SKILL.md"),
                &format!("---\nname: {n}\ndescription: Cuándo usar esta skill, en una línea\n---\n# {n}\n\nPasos e instrucciones detalladas.\n"),
            );
        }
        return Act::Done;
    }
    let sk = dir_items("skills", "SKILL.md");
    for i in &sk {
        row(&i.name, &desc(i));
    }
    if sk.is_empty() {
        say("sin skills");
    }
    say(
        "/skills new <nombre>. El agente las carga con la herramienta skill cuando la tarea encaja",
    );
    Act::Done
}

fn cmd_powers(rest: &str) -> Act {
    let (sub, arg) = rest
        .split_once(' ')
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((rest, ""));
    match sub {
        "new" if !slug(arg).is_empty() => {
            let n = slug(arg);
            let d = project().join("powers").join(&n);
            let ok = write_new(
                &d.join("POWER.md"),
                &format!("---\nname: {n}\ndescription: Qué aporta este power\nkeywords: palabra1, palabra2\n---\n# {n}\n\nInstrucciones del power. Sus servidores MCP van en mcp.json de esta carpeta.\n"),
            );
            if ok {
                let _ = fs::write(d.join("mcp.json"), "{\n  \"mcpServers\": {}\n}\n");
            }
        }
        "install" if !arg.is_empty() => {
            let name = arg
                .trim_end_matches(|c| c == '/' || c == '\\')
                .rsplit(|c| c == '/' || c == '\\')
                .next()
                .unwrap_or("power")
                .trim_end_matches(".git")
                .to_string();
            let dest = project().join("powers").join(&name);
            if dest.exists() {
                bad(&format!("ya existe {}", dest.display()));
                return Act::Done;
            }
            let res = if arg.starts_with("http") || arg.starts_with("git@") {
                match Command::new("git")
                    .args(["clone", "--depth", "1", arg])
                    .arg(&dest)
                    .output()
                {
                    Ok(o) if o.status.success() => Ok(()),
                    Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
                    Err(e) => Err(e.to_string()),
                }
            } else {
                copy_dir(Path::new(arg), &dest).map_err(|e| e.to_string())
            };
            match res {
                Ok(()) if dest.join("POWER.md").is_file() => {
                    okk(&format!(
                        "power instalado: {name}. Usa /new para cargar sus servidores MCP"
                    ));
                    reload();
                }
                Ok(()) => bad("se copió, pero no tiene POWER.md en la raíz"),
                Err(e) => bad(&e),
            }
        }
        _ => {
            let pw = dir_items("powers", "POWER.md");
            for i in &pw {
                row(&i.name, &desc(i));
            }
            if pw.is_empty() {
                say("sin powers");
            }
            say("/powers new <nombre> · /powers install <carpeta o url git>");
        }
    }
    Act::Done
}

fn cmd_memory(rest: &str) -> Act {
    let (sub, arg) = rest
        .split_once(' ')
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((rest, ""));
    match sub {
        "add" if !arg.is_empty() => {
            let (g, t) = match arg.strip_prefix("-g ") {
                Some(x) => (true, x),
                None => (false, arg),
            };
            let scope = if g { "global" } else { "project" };
            match t_memory(&json!({ "action": "add", "text": t, "scope": scope })) {
                Ok(m) => {
                    reload();
                    okk(&m);
                }
                Err(e) => bad(&e),
            }
        }
        "forget" if !arg.is_empty() => {
            for scope in ["project", "global"] {
                if let Ok(m) = t_memory(&json!({ "action": "forget", "text": arg, "scope": scope }))
                {
                    say(&format!("{scope}: {m}"));
                }
            }
            reload();
        }
        _ => {
            let m = memory_text();
            if m.trim().is_empty() {
                say("memoria vacía");
            } else {
                for l in m.lines() {
                    say(l);
                }
            }
            say("/memory add [-g] <texto> · /memory forget <texto>. El agente también la usa solo");
        }
    }
    Act::Done
}

fn cmd_harness(_rest: &str) -> Act {
    for l in crate::harness::report().lines() {
        say(l);
    }
    for l in crate::harness::tail_log().lines() {
        say(l);
    }
    Act::Done
}

fn cmd_odd(rest: &str) -> Act {
    let dir = crate::limpiar::estado("odd");
    let (sub, arg) = rest
        .split_once(' ')
        .map(|(a, b)| (a, b.trim()))
        .unwrap_or((rest, ""));
    if sub == "resume" {
        let f = dir.join(format!("{arg}.md"));
        if arg.is_empty() || !f.is_file() {
            bad(&format!(
                "uso: /odd resume <feature>. No existe {}",
                f.display()
            ));
            return Act::Done;
        }
        return Act::Send(format!(
            "Resume the ODD feature in {}. Read the whole document, reconcile it with the current code and git diff, then execute the next unchecked task, verify it by running the build or the tests, and mark it [x] only with observed proof. Append the evidence to the Log section.",
            f.display()
        ));
    }
    let mut any = false;
    if let Ok(rd) = fs::read_dir(&dir) {
        let mut es: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            any = true;
            let t = read(&p);
            let done = t.matches("- [x]").count();
            let todo = t.matches("- [ ]").count();
            row(
                p.file_stem().and_then(|x| x.to_str()).unwrap_or(""),
                &format!("{done}/{} tareas", done + todo),
            );
        }
    }
    if !any {
        say("sin features ODD. El agente crea ~/.jarvis/odd/<feature>.md solo en trabajo grande");
    }
    say("ODD va activo siempre. /odd resume <feature> retoma una feature");
    Act::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_contexto_lleva_las_reglas_de_escritura() {
        let c = context();
        assert!(c.contains("about 19% faster"), "falta HUMANO");
        assert!(c.contains("Leave no provenance"), "falta HUELLA");
        assert!(c.contains("Leave the user's project clean"), "falta RESIDUO");
        assert!(c.contains("estilo-humano"), "falta la skill de estilo");
    }

    #[test]
    fn el_material_de_estilo_viaja_en_el_exe() {
        for nombre in crate::assets::ESTILO {
            let t = crate::assets::estilo(nombre).unwrap_or_else(|| panic!("falta {nombre}"));
            assert!(t.len() > 1000, "{nombre} vacio");
        }
        assert!(crate::assets::skill("estilo-humano").is_some());
        let sintesis = t_estilo(&json!({})).unwrap();
        assert!(sintesis.contains("Las 20 reglas deducidas"));
        let extractos = t_estilo(&json!({ "archivo": "01" })).unwrap();
        assert!(extractos.contains("Hofmeister"));
        assert!(t_estilo(&json!({ "archivo": "11" })).is_err());
    }

    #[test]
    fn login_de_claude_usa_los_argumentos_del_adaptador() {
        let (bins, args) = login_command("claude").unwrap();
        assert_eq!(bins, vec![npx()]);
        assert_eq!(
            args,
            strings(&["-y", CLAUDE_ACP, "--cli", "auth", "login", "--claudeai"])
        );
        let (_, args) = login_command("claude-console").unwrap();
        assert_eq!(args.last().map(String::as_str), Some("--console"));
        let (_, args) = login_command("codex").unwrap();
        assert_eq!(args, strings(&["-y", "@openai/codex@latest", "login"]));
    }

    #[test]
    fn motores_sin_login_de_terminal_van_por_acp() {
        assert!(login_command("gemini").is_none());
        assert!(login_command("qwen").is_none());
        assert!(login_command("cline").is_none());
        assert!(login_command("nada").is_none());
    }

    #[test]
    fn opencode_limitado_a_las_herramientas_de_los_servidores_mcp() {
        env::set_var("REAL_BACKEND", "opencode");
        env::remove_var("JARVIS_OPENCODE_TOOLS");
        let envs = backend_env();
        let cfg = envs
            .iter()
            .find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT")
            .map(|(_, v)| v.clone())
            .expect("falta OPENCODE_CONFIG_CONTENT");
        let v: Value = serde_json::from_str(&cfg).expect("config no es JSON");
        let perm = v["permission"].as_object().unwrap();
        // las propias de opencode, denegadas; execute (Code Mode) se queda: denegarla dispara
        // el filtro de clientes de opencode zen con los modelos gratis (provider.free-limit)
        for t in ["read", "write", "edit", "shell", "grep"] {
            assert_eq!(perm[t], "deny", "falta denegar {t}");
        }
        assert!(perm.get("execute").is_none(), "execute no debe denegarse");
        // y con la valvula de escape se mantienen las herramientas propias
        env::set_var("JARVIS_OPENCODE_TOOLS", "1");
        assert!(backend_env().is_empty());
        env::remove_var("JARVIS_OPENCODE_TOOLS");
        env::remove_var("REAL_BACKEND");
    }

    #[test]
    fn motor_valida_la_clave() {
        assert_eq!(check_backend("Codex"), Ok("codex"));
        assert_eq!(check_backend("claude-console"), Ok("claude-console"));
        assert!(check_backend("nada").is_err());
        assert!(backend_keys().contains(&"custom"));
    }

    #[test]
    fn comillas_agrupan_rutas_con_espacios() {
        env::set_var(
            "REAL_TEST_WORDS",
            "\"C:\\Program Files\\x\\agent.exe\" --acp  -v",
        );
        assert_eq!(
            words("REAL_TEST_WORDS"),
            strings(&["C:\\Program Files\\x\\agent.exe", "--acp", "-v"])
        );
        env::set_var("REAL_TEST_WORDS", "opencode.cmd acp");
        assert_eq!(words("REAL_TEST_WORDS"), strings(&["opencode.cmd", "acp"]));
        assert!(words("REAL_TEST_WORDS_SIN_DEFINIR").is_empty());
    }

    #[test]
    fn authenticate_nunca_recibe_un_metodo_de_terminal() {
        let methods = json!([
            { "id": "claude-ai-login", "type": "terminal", "args": ["--cli"] },
            { "id": "copilot-login", "_meta": { "terminal-auth": { "command": "copilot", "args": ["login"] } } },
            { "id": "chat-gpt", "name": "ChatGPT" }
        ]);
        assert_eq!(auth_method(&methods).as_deref(), Some("chat-gpt"));
        let terminal_only =
            json!([{ "id": "opencode-login", "type": "terminal", "args": ["--login"] }]);
        assert_eq!(auth_method(&terminal_only), None);
        assert_eq!(auth_method(&json!([])), None);
    }
}
