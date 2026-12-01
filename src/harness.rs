// Autogestion del harness: la IA agrega skills, agentes, steering, hooks, servidores MCP y
// herramientas propias en carpetas .jarvis, con copia de respaldo y registro de cada cambio.
// No toca permissions.json ni borra hooks: eso queda en manos del usuario.
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const BUILTIN: [&str; 15] = [
    "read", "write", "edit", "list", "glob", "grep", "bash", "todo", "webfetch", "memory", "job",
    "skill", "subagent", "codemode", "harness",
];
const EVENTS: [&str; 8] = [
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "Stop",
    "SubagentStop",
    "UserPromptSubmit",
    "PreCompact",
    "SessionStart",
];
const TYPES: [&str; 6] = ["string", "integer", "number", "boolean", "array", "object"];
const MAX_BODY: usize = 20_000;
const ABOUT: &str = "Extend and inspect your own harness (jarvis-code) when a task is blocked by a missing capability. action: status (what exists), add_tool (custom tool backed by a command; every argument reaches it as the environment variable JARVIS_ARG_<NAME>, never pasted into the command; in cmd read it as !JARVIS_ARG_NAME!, never as %JARVIS_ARG_NAME%), run (call a custom tool now; args is an object), add_skill, add_agent, add_steering, add_hook (event, match, command), add_mcp (name plus url or command; mcp_args for its arguments), remove (kind and name), log, reload. scope is project (default) or global. Every change is backed up and logged. permissions.json and removing hooks are not available: they stay with the user.";

fn root(scope: &str) -> PathBuf {
    if scope == "global" {
        let h = env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .unwrap_or_default();
        PathBuf::from(h).join(".jarvis")
    } else {
        env::current_dir().unwrap_or_default().join(".jarvis")
    }
}

fn roots() -> Vec<PathBuf> {
    let (g, p) = (root("global"), root("project"));
    if g == p {
        vec![g]
    } else {
        vec![g, p]
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn slug(s: &str, sep: char) -> String {
    let mut o = String::new();
    for c in s.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            o.push(c);
        } else if matches!(c, '-' | '_' | ' ') && !o.is_empty() && !o.ends_with(sep) {
            o.push(sep);
        }
    }
    o.trim_end_matches(sep).chars().take(40).collect()
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    match a[k].as_str() {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(format!("falta '{k}'")),
    }
}

fn body(a: &Value, k: &str) -> Result<String, String> {
    let s = text(a, k)?;
    if s.len() > MAX_BODY {
        return Err(format!("'{k}' pasa de {MAX_BODY} caracteres"));
    }
    Ok(s.to_string())
}

fn read_json(p: &Path) -> Value {
    fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or(Value::Null)
}

// Un json que existe pero esta roto no se pisa.
fn load_json(p: &Path) -> Result<Value, String> {
    let Ok(t) = fs::read_to_string(p) else {
        return Ok(Value::Null);
    };
    let t = t.trim_start_matches('\u{feff}');
    if t.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(t)
        .map_err(|e| format!("{} no es un json valido ({e}); no lo toco", p.display()))
}

fn log(r: &Path, line: &str) {
    use std::io::Write;
    let _ = fs::create_dir_all(r);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(r.join("harness.log"))
    {
        let _ = writeln!(f, "{} {}", now(), line);
    }
}

fn backup(r: &Path, p: &Path) {
    if !p.exists() {
        return;
    }
    let dir = r.join("backups");
    let _ = fs::create_dir_all(&dir);
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let dst = dir.join(format!("{}-{}", now(), name));
    if p.is_dir() {
        let _ = fs::rename(p, dst);
    } else {
        let _ = fs::copy(p, dst);
    }
}

// true si reemplazo un archivo que ya existia (con copia en backups).
fn put(r: &Path, p: &Path, content: &str) -> Result<bool, String> {
    let existed = p.exists();
    backup(r, p);
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(p, content).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(existed)
}

fn write_json(r: &Path, p: &Path, v: &Value) -> Result<bool, String> {
    put(r, p, &serde_json::to_string_pretty(v).unwrap_or_default())
}

// Avisa al CLI: contexto nuevo en el siguiente mensaje, o sesion nueva (servidores MCP).
fn flag(r: &Path, session: bool) {
    let f = r.join("reload.flag");
    if session || !f.exists() {
        let _ = fs::write(&f, if session { "session" } else { "context" });
    }
}

fn verb(replaced: bool) -> &'static str {
    if replaced {
        "reemplazado (copia en backups)"
    } else {
        "creado"
    }
}

fn md(r: &Path, p: &Path, front: &[(&str, String)], b: &str) -> Result<bool, String> {
    let mut t = String::from("---\n");
    for (k, v) in front {
        t.push_str(&format!("{k}: {v}\n"));
    }
    t.push_str("---\n");
    t.push_str(b.trim_end());
    t.push('\n');
    put(r, p, &t)
}

fn add_skill(a: &Value, r: &Path) -> Result<String, String> {
    let n = slug(text(a, "name")?, '-');
    if n.is_empty() {
        return Err("nombre invalido".to_string());
    }
    let p = r.join("skills").join(&n).join("SKILL.md");
    let re = md(
        r,
        &p,
        &[
            ("name", n.clone()),
            ("description", one_line(text(a, "description")?)),
        ],
        &body(a, "body")?,
    )?;
    flag(r, false);
    Ok(format!(
        "skill '{n}' {} en {}. Aparece en tu contexto desde el siguiente mensaje.",
        verb(re),
        p.display()
    ))
}

fn add_agent(a: &Value, r: &Path) -> Result<String, String> {
    let n = slug(text(a, "name")?, '-');
    if n.is_empty() {
        return Err("nombre invalido".to_string());
    }
    let ro = a["readonly"].as_bool().unwrap_or(false);
    let p = r.join("agents").join(format!("{n}.md"));
    let re = md(
        r,
        &p,
        &[
            ("description", one_line(text(a, "description")?)),
            ("readonly", ro.to_string()),
        ],
        &body(a, "body")?,
    )?;
    flag(r, false);
    Ok(format!(
        "agente '{n}' {} en {}. Pasa '{n}' como agent a la herramienta subagent.",
        verb(re),
        p.display()
    ))
}

fn add_steering(a: &Value, r: &Path) -> Result<String, String> {
    let n = slug(text(a, "name")?, '-');
    if n.is_empty() {
        return Err("nombre invalido".to_string());
    }
    let inc = if a["manual"].as_bool().unwrap_or(false) {
        "manual"
    } else {
        "always"
    };
    let p = r.join("steering").join(format!("{n}.md"));
    let re = md(r, &p, &[("inclusion", inc.to_string())], &body(a, "body")?)?;
    flag(r, false);
    Ok(format!(
        "steering '{n}' {} en {} (inclusion {inc}). Rige desde el siguiente mensaje.",
        verb(re),
        p.display()
    ))
}

fn add_hook(a: &Value, r: &Path) -> Result<String, String> {
    let ev = text(a, "event")?.trim();
    let Some(ev) = EVENTS.iter().copied().find(|e| e.eq_ignore_ascii_case(ev)) else {
        return Err(format!(
            "evento desconocido; usa uno de: {}",
            EVENTS.join(", ")
        ));
    };
    let m = a["match"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("*");
    let c = text(a, "command")?;
    let p = r.join("hooks.json");
    let cur = load_json(&p)?;
    if !cur.is_null() && !cur.is_array() {
        return Err(
            "hooks.json usa el formato de objeto; no lo edito, pidele al usuario que lo cambie"
                .to_string(),
        );
    }
    let mut arr = cur.as_array().cloned().unwrap_or_default();
    arr.push(json!({ "event": ev, "match": m, "command": c }));
    write_json(r, &p, &Value::Array(arr))?;
    Ok(format!(
        "hook {ev} (filtro {m}) agregado en {}. Rige al instante.",
        p.display()
    ))
}

fn add_mcp(a: &Value, r: &Path) -> Result<String, String> {
    let n = slug(text(a, "name")?, '-');
    if n.is_empty() || n == "jarvis" {
        return Err("nombre invalido o reservado".to_string());
    }
    let cfg = if let Some(u) = a["url"].as_str().filter(|s| !s.trim().is_empty()) {
        if !(u.starts_with("https://") || u.starts_with("http://")) {
            return Err("url debe empezar por http:// o https://".to_string());
        }
        json!({ "url": u })
    } else if let Some(c) = a["command"].as_str().filter(|s| !s.trim().is_empty()) {
        let args: Vec<String> = a["mcp_args"]
            .as_array()
            .map(|x| {
                x.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        json!({ "command": c, "args": args })
    } else {
        return Err("falta 'url' o 'command'".to_string());
    };
    let p = r.join("mcp.json");
    let mut cur = load_json(&p)?;
    if cur.is_null() {
        cur = json!({});
    }
    let Some(o) = cur.as_object_mut() else {
        return Err("mcp.json no es un objeto".to_string());
    };
    let servers = o.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(sm) = servers.as_object_mut() else {
        return Err("mcpServers no es un objeto".to_string());
    };
    sm.insert(n.clone(), cfg);
    write_json(r, &p, &cur)?;
    flag(r, true);
    Ok(format!("servidor mcp '{n}' agregado en {}. Sus herramientas aparecen cuando la sesion se reinicie, el CLI lo hace antes del siguiente mensaje del usuario.", p.display()))
}

fn add_tool(a: &Value, r: &Path) -> Result<String, String> {
    let n = slug(text(a, "name")?, '_');
    if n.is_empty() || BUILTIN.contains(&n.as_str()) {
        return Err(format!("nombre invalido o reservado: '{n}'"));
    }
    let desc = one_line(text(a, "description")?);
    let cmd = body(a, "command")?;
    let shell = a["shell"].as_str().unwrap_or("default");
    if !["default", "cmd", "powershell", "sh"].contains(&shell) {
        return Err("shell debe ser default, cmd, powershell o sh".to_string());
    }
    let mut params = Map::new();
    if let Some(o) = a["params"].as_object() {
        for (k, v) in o {
            if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(format!("nombre de parametro invalido: {k}"));
            }
            let ty = v["type"].as_str().unwrap_or("string");
            if !TYPES.contains(&ty) {
                return Err(format!("tipo invalido en {k}: {ty}"));
            }
            let d = v["description"]
                .as_str()
                .or_else(|| v.as_str())
                .unwrap_or("");
            params.insert(k.clone(), json!({ "type": ty, "description": d }));
        }
    }
    let required: Vec<String> = a["required"]
        .as_array()
        .map(|x| {
            x.iter()
                .filter_map(|v| v.as_str())
                .filter(|k| params.contains_key(*k))
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let secs = a["timeout"].as_u64().unwrap_or(120).clamp(1, 600);
    let m = json!({ "name": n, "description": desc, "command": cmd, "shell": shell, "params": params, "required": required, "timeout": secs });
    let p = r.join("customtools").join(format!("{n}.json"));
    let re = write_json(r, &p, &m)?;
    flag(r, false);
    Ok(format!("herramienta propia '{n}' {} en {}. Usala ya con harness action run, name {n} y args con sus parametros. Cada argumento llega como la variable de entorno JARVIS_ARG_<NOMBRE> (en cmd leela con !JARVIS_ARG_NOMBRE!, nunca con signos de porcentaje). Sera herramienta nativa en la proxima sesion.", verb(re), p.display()))
}

fn remove(a: &Value, r: &Path) -> Result<String, String> {
    let kind = text(a, "kind")?;
    let name = text(a, "name")?;
    if kind == "mcp" {
        let n = slug(name, '-');
        if n == "jarvis" {
            return Err("jarvis no se puede quitar".to_string());
        }
        let p = r.join("mcp.json");
        let mut cur = load_json(&p)?;
        let had = cur["mcpServers"]
            .as_object_mut()
            .and_then(|o| o.remove(&n))
            .is_some();
        if !had {
            return Err(format!("no hay un servidor mcp '{n}' en {}", p.display()));
        }
        write_json(r, &p, &cur)?;
        flag(r, true);
        return Ok(format!("servidor mcp '{n}' quitado de {}", p.display()));
    }
    let p = match kind {
        "skill" => r.join("skills").join(slug(name, '-')),
        "agent" => r.join("agents").join(format!("{}.md", slug(name, '-'))),
        "steering" => r.join("steering").join(format!("{}.md", slug(name, '-'))),
        "tool" => r
            .join("customtools")
            .join(format!("{}.json", slug(name, '_'))),
        _ => return Err("kind debe ser skill, agent, steering, tool o mcp".to_string()),
    };
    if !p.exists() {
        return Err(format!(
            "no existe {} (prueba con scope global)",
            p.display()
        ));
    }
    backup(r, &p);
    if p.exists() {
        let _ = fs::remove_file(&p);
    }
    flag(r, false);
    Ok(format!(
        "{kind} '{name}' quitado; copia en {}",
        r.join("backups").display()
    ))
}

fn load_tools() -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for r in roots() {
        let Ok(rd) = fs::read_dir(r.join("customtools")) else {
            continue;
        };
        let mut es: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        es.sort();
        for p in es {
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let v = read_json(&p);
            let (Some(n), Some(_)) = (v["name"].as_str(), v["command"].as_str()) else {
                continue;
            };
            if BUILTIN.contains(&n) {
                continue;
            }
            let n = n.to_string();
            out.retain(|t| t["name"].as_str() != Some(n.as_str()));
            out.push(v);
        }
    }
    out
}

pub fn custom_defs() -> Vec<Value> {
    if env::var_os("JARVIS_READONLY").is_some() {
        return Vec::new();
    }
    load_tools()
        .iter()
        .map(|t| {
            let props = if t["params"].is_object() { t["params"].clone() } else { json!({}) };
            let req = t["required"].as_array().cloned().unwrap_or_default();
            let d = format!("(custom tool) {}", t["description"].as_str().unwrap_or(""));
            json!({ "name": t["name"], "description": d, "inputSchema": { "type": "object", "properties": props, "required": req } })
        })
        .collect()
}

#[cfg(windows)]
fn raw(c: &mut Command, s: &str) {
    c.raw_arg(s);
}

#[cfg(not(windows))]
fn raw(c: &mut Command, s: &str) {
    c.arg(s);
}

fn shell_cmd(shell: &str, cmd: &str) -> Command {
    let sh = match shell {
        "default" => {
            if cfg!(windows) {
                "cmd"
            } else {
                "sh"
            }
        }
        s => s,
    };
    match sh {
        "powershell" => {
            let mut c = Command::new("powershell");
            c.arg("-NoProfile").arg("-NonInteractive").arg("-Command");
            raw(&mut c, cmd);
            c
        }
        "sh" => {
            let mut c = Command::new("sh");
            c.arg("-c").arg(cmd);
            c
        }
        _ => {
            let mut c = Command::new("cmd");
            c.arg("/V:ON").arg("/C");
            raw(&mut c, cmd);
            c
        }
    }
}

// Los argumentos viajan como variables de entorno, nunca dentro del texto del comando.
fn exec(t: &Value, a: &Value) -> Result<String, String> {
    let secs = t["timeout"].as_u64().unwrap_or(120);
    let mut c = shell_cmd(
        t["shell"].as_str().unwrap_or("default"),
        t["command"].as_str().unwrap_or(""),
    );
    if let Some(o) = a.as_object() {
        for (k, v) in o {
            let key: String = k
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() {
                        ch.to_ascii_uppercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            let val = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            c.env(format!("JARVIS_ARG_{key}"), val);
        }
    }
    c.env("JARVIS_ARGS", a.to_string());
    let Some((code, out)) = crate::check::run(c, secs) else {
        return Err("no se pudo ejecutar el comando".to_string());
    };
    let out = out.trim_end().to_string();
    if code == -9 {
        return Err(out);
    }
    if code == 0 {
        Ok(if out.is_empty() {
            "(sin salida)".to_string()
        } else {
            out
        })
    } else {
        Err(format!("{out}\n[exit {code}]"))
    }
}

pub fn run_custom(name: &str, a: &Value) -> Option<Result<String, String>> {
    let t = load_tools()
        .into_iter()
        .find(|t| t["name"].as_str() == Some(name))?;
    if env::var_os("JARVIS_READONLY").is_some() {
        return Some(Err(format!(
            "{name} no esta disponible: este subagente es de solo lectura"
        )));
    }
    Some(exec(&t, a))
}

pub fn context_block() -> String {
    let t = load_tools();
    if t.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n\n# Custom tools you added with the harness tool (call them as native tools when listed, otherwise with harness action run)\n");
    for x in &t {
        s.push_str(&format!(
            "- {}: {}\n",
            x["name"].as_str().unwrap_or(""),
            x["description"].as_str().unwrap_or("")
        ));
    }
    s
}

fn names(dir: &Path, ext: &str) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            if ext.is_empty() {
                if p.join("SKILL.md").is_file() {
                    p.file_name().map(|n| n.to_string_lossy().to_string())
                } else {
                    None
                }
            } else if p.extension().and_then(|x| x.to_str()) == Some(ext) {
                p.file_stem().map(|n| n.to_string_lossy().to_string())
            } else {
                None
            }
        })
        .collect();
    v.sort();
    v
}

fn count(v: &Value) -> usize {
    v.as_array().map_or(0, |a| a.len())
}

pub fn report() -> String {
    let g = root("global");
    let mut o = String::new();
    for r in roots() {
        o.push_str(&format!(
            "[{}] {}\n",
            if r == g { "global" } else { "proyecto" },
            r.display()
        ));
        let rows = [
            ("skills", names(&r.join("skills"), "")),
            ("agents", names(&r.join("agents"), "md")),
            ("steering", names(&r.join("steering"), "md")),
            ("customtools", names(&r.join("customtools"), "json")),
        ];
        for (k, v) in rows {
            o.push_str(&format!(
                "  {k}: {}\n",
                if v.is_empty() {
                    "-".to_string()
                } else {
                    v.join(", ")
                }
            ));
        }
        let h = read_json(&r.join("hooks.json"));
        let hs = if h.is_array() {
            count(&h).to_string()
        } else if h.is_null() {
            "0".to_string()
        } else {
            "formato objeto".to_string()
        };
        o.push_str(&format!("  hooks: {hs}\n"));
        let ms: Vec<String> = read_json(&r.join("mcp.json"))["mcpServers"]
            .as_object()
            .map(|x| x.keys().cloned().collect())
            .unwrap_or_default();
        o.push_str(&format!(
            "  mcp: {}\n",
            if ms.is_empty() {
                "-".to_string()
            } else {
                ms.join(", ")
            }
        ));
        let p = read_json(&r.join("permissions.json"));
        o.push_str(&format!(
            "  permisos (solo lectura): {} allow, {} deny\n",
            count(&p["allow"]),
            count(&p["deny"])
        ));
    }
    o.push_str("Efecto: skills, agentes y steering entran en el siguiente mensaje; hooks al instante; mcp y herramientas nativas al reiniciar la sesion. Copias en .jarvis/backups, registro en .jarvis/harness.log.\n");
    o
}

pub fn tail_log() -> String {
    let mut o = String::new();
    for r in roots() {
        let t = fs::read_to_string(r.join("harness.log")).unwrap_or_default();
        let ls: Vec<&str> = t.lines().collect();
        for l in &ls[ls.len().saturating_sub(15)..] {
            o.push_str(&format!("log {l}\n"));
        }
    }
    if o.is_empty() {
        "registro vacio: la IA aun no cambio su harness".to_string()
    } else {
        o
    }
}

pub fn def() -> Value {
    let mut p = Map::new();
    p.insert("action".to_string(), json!({ "type": "string", "enum": ["status", "add_tool", "run", "add_skill", "add_agent", "add_steering", "add_hook", "add_mcp", "remove", "log", "reload"] }));
    for (k, d) in [
        ("scope", "project (default) or global"),
        ("name", "name of the tool, skill, agent, steering file or mcp server"),
        ("description", "one line: what it does or when to use it"),
        ("body", "full text of the skill, agent or steering file"),
        ("command", "add_tool: command to run. add_hook: hook command. add_mcp: command of a local server"),
        ("shell", "add_tool: default, cmd, powershell or sh"),
        ("event", "add_hook: PreToolUse, PostToolUse, Notification, Stop, SubagentStop, UserPromptSubmit, PreCompact or SessionStart"),
        ("match", "add_hook: tool name filter (regex, * for all)"),
        ("url", "add_mcp: address of a remote server"),
        ("kind", "remove: skill, agent, steering, tool or mcp"),
    ] {
        p.insert(k.to_string(), json!({ "type": "string", "description": d }));
    }
    p.insert("params".to_string(), json!({ "type": "object", "description": "add_tool: argument name -> {type, description}" }));
    p.insert(
        "required".to_string(),
        json!({ "type": "array", "items": { "type": "string" } }),
    );
    p.insert(
        "args".to_string(),
        json!({ "type": "object", "description": "run: arguments for the custom tool" }),
    );
    p.insert(
        "mcp_args".to_string(),
        json!({ "type": "array", "items": { "type": "string" } }),
    );
    p.insert("timeout".to_string(), json!({ "type": "integer" }));
    for k in ["readonly", "manual", "session"] {
        p.insert(k.to_string(), json!({ "type": "boolean" }));
    }
    json!({ "name": "harness", "description": ABOUT, "inputSchema": { "type": "object", "properties": p, "required": ["action"] } })
}

pub fn run(a: &Value) -> Result<String, String> {
    let act = a["action"].as_str().unwrap_or("status");
    let scope = if a["scope"].as_str() == Some("global") {
        "global"
    } else {
        "project"
    };
    let r = root(scope);
    let out = match act {
        "status" => return Ok(report()),
        "log" => return Ok(tail_log()),
        "run" => {
            let n = text(a, "name")?;
            let args = a.get("args").cloned().unwrap_or(json!({}));
            return run_custom(n, &args).unwrap_or_else(|| Err(format!("no existe la herramienta propia '{n}'")));
        }
        "add_skill" => add_skill(a, &r),
        "add_agent" => add_agent(a, &r),
        "add_steering" => add_steering(a, &r),
        "add_hook" => add_hook(a, &r),
        "add_mcp" => add_mcp(a, &r),
        "add_tool" => add_tool(a, &r),
        "remove" => remove(a, &r),
        "reload" => {
            flag(&r, a["session"].as_bool().unwrap_or(false));
            Ok("recarga pedida: el CLI la aplica antes del siguiente mensaje del usuario".to_string())
        }
        _ => Err(format!("accion desconocida: {act}. Usa status, log, run, add_skill, add_agent, add_steering, add_hook, add_mcp, add_tool, remove o reload")),
    };
    if let Ok(m) = &out {
        log(
            &r,
            &format!("{act} [{scope}] {}", m.lines().next().unwrap_or("")),
        );
    }
    out
}
