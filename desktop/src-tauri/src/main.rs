//! REAL CLI — cliente de escritorio (Tauri v2).
//!
//! Envoltorio estilo PandaCode del agente de código: el motor (kiro-cli por defecto;
//! `REAL_ACP_CMD` para otro, p. ej. `REAL_ACP_CMD="python3 scripts/fake-acp-agent.py"`)
//! habla ACP (NDJSON-RPC por stdio) y las herramientas son las del propio CLI
//! (`real --mcp <cwd>`, el mismo servidor jarvis que usa real-cli por dentro).
//! `REAL_DESKTOP_TOOLS=0` abre la sesión sin las herramientas del CLI.
//! `REAL_DESKTOP_CWD` fija el directorio del proyecto. Los permisos de herramientas
//! deniegan por defecto; se permiten con el interruptor de la app o `REAL_DESKTOP_AUTO_ALLOW=1`.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};

const PROTOCOL: u64 = 1;

type Pending = Arc<Mutex<HashMap<u64, Sender<Value>>>>;

struct AppState {
    engine: Mutex<Option<Arc<Engine>>>,
    cwd: String,
    /// Permisos sin preguntar (apagado por defecto: nunca se aprueba en silencio).
    auto_allow: Arc<Mutex<bool>>,
}

/// Terminal que el motor abre vía ACP (`terminal/create`), con salida acotada en memoria.
struct Term {
    child: Child,
    buf: Arc<Mutex<Vec<u8>>>,
    limit: usize,
}

/// Tope duro del buffer: más allá de esto se descarta el principio (el motor ya pide
/// `outputByteLimit`; perder el final sería peor que perder el principio).
const MAX_TERM_BUF: usize = 8 * 1024 * 1024;

struct Engine {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    session: Mutex<Option<String>>,
    pending: Pending,
    next_id: Mutex<u64>,
    terms: Mutex<HashMap<String, Term>>,
    next_term: Mutex<u64>,
    /// Se marca con acp_cancel; `terminal/wait_for_exit` lo consulta para abortar.
    cancel: Arc<AtomicBool>,
    /// Interruptor «Permitir herramientas» compartido con el frontend.
    auto_allow: Arc<Mutex<bool>>,
}

impl Engine {
    fn auto_allow_ref(&self) -> &Arc<Mutex<bool>> {
        &self.auto_allow
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
        if let Ok(mut terms) = self.terms.lock() {
            for (_, t) in terms.iter_mut() {
                let _ = t.child.kill();
            }
        }
    }
}

fn pump<R: Read + Send + 'static>(mut r: R, buf: Arc<Mutex<Vec<u8>>>) {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut g) = buf.lock() {
                        g.extend_from_slice(&chunk[..n]);
                        if g.len() > MAX_TERM_BUF {
                            let at = g.len() - MAX_TERM_BUF / 2;
                            let keep = g.split_off(at);
                            *g = keep;
                        }
                    }
                }
            }
        }
    });
}

fn terminate_child(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    let _ = child.kill();
    child.wait()
}

fn jarvis_home() -> PathBuf {
    PathBuf::from(env::var("USERPROFILE").or_else(|_| env::var("HOME")).unwrap_or_else(|_| ".".to_string()))
}

fn status_file() -> PathBuf {
    env::var("REAL_STATUS_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| jarvis_home().join(".jarvis").join("status.json"))
}

fn subagents_dir() -> PathBuf {
    jarvis_home().join(".jarvis").join("subagents")
}

fn engine_cmd() -> (String, Vec<String>) {
    if let Ok(c) = env::var("REAL_ACP_CMD") {
        let mut parts = c.split_whitespace().map(String::from);
        if let Some(bin) = parts.next() {
            return (bin, parts.collect());
        }
    }
    ("kiro-cli".to_string(), vec!["acp".to_string()])
}

/// La herramienta jarvis (`real --mcp`) es el puente con todo lo de Real CLI, como en pandacode.
fn jarvis_mcp_entry(cwd: &str) -> Value {
    let real = env::var("REAL_CLI_BIN").unwrap_or_else(|_| "real".to_string());
    json!([{
        "name": "jarvis",
        "command": real,
        "args": ["--mcp", cwd],
        "env": [{
            "name": "REAL_BACKEND",
            "value": env::var("REAL_BACKEND").unwrap_or_else(|_| "kiro".to_string()),
        }],
    }])
}

fn send_line(stdin: &Mutex<ChildStdin>, msg: &Value) -> Result<(), String> {
    let mut g = stdin.lock().map_err(|e| e.to_string())?;
    writeln!(g, "{msg}").map_err(|e| e.to_string())?;
    g.flush().map_err(|e| e.to_string())
}

fn send_request(stdin: &Mutex<ChildStdin>, id: u64, method: &str, params: Value) -> Result<(), String> {
    send_line(stdin, &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
}

fn send_notification(stdin: &Mutex<ChildStdin>, method: &str, params: Value) -> Result<(), String> {
    send_line(stdin, &json!({ "jsonrpc": "2.0", "method": method, "params": params }))
}

fn next_id(engine: &Engine) -> u64 {
    let mut g = engine.next_id.lock().unwrap_or_else(|e| e.into_inner());
    let id = *g;
    *g += 1;
    id
}

// ----- servidor ACP: archivos y terminal (mismas formas que el cliente TUI) -----

fn fs_read(p: &Value) -> Result<Value, String> {
    let path = p["path"].as_str().ok_or("falta path")?;
    let content = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let line = p["line"].as_u64();
    let limit = p["limit"].as_u64();
    let content = if line.is_some() || limit.is_some() {
        let skip = line.unwrap_or(1).saturating_sub(1) as usize;
        let take = limit.map(|l| l as usize).unwrap_or(usize::MAX);
        content
            .lines()
            .skip(skip)
            .take(take)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        content
    };
    Ok(json!({ "content": content }))
}

fn fs_write(p: &Value) -> Result<Value, String> {
    let path = p["path"].as_str().ok_or("falta path")?;
    let content = p["content"].as_str().unwrap_or("");
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(path, content).map_err(|e| format!("{path}: {e}"))?;
    Ok(Value::Null)
}

fn terminal(engine: &Arc<Engine>, m: &str, p: &Value) -> Result<Value, String> {
    match m {
        "terminal/create" => {
            let command = p["command"].as_str().ok_or("falta command")?.to_string();
            let args: Vec<String> = p["args"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let mut cmd = if args.is_empty() && command.contains(' ') {
                if cfg!(windows) {
                    let mut c = Command::new("cmd");
                    c.arg("/C").arg(&command);
                    c
                } else {
                    let mut c = Command::new("sh");
                    c.arg("-c").arg(&command);
                    c
                }
            } else {
                let mut c = Command::new(&command);
                c.args(&args);
                c
            };
            if let Some(cwd) = p["cwd"].as_str() {
                cmd.current_dir(cwd);
            }
            if let Some(envs) = p["env"].as_array() {
                for e in envs {
                    if let (Some(k), Some(v)) = (e["name"].as_str(), e["value"].as_str()) {
                        cmd.env(k, v);
                    }
                }
            }
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
            let mut child = cmd.spawn().map_err(|e| format!("{command}: {e}"))?;
            let buf = Arc::new(Mutex::new(Vec::new()));
            if let Some(o) = child.stdout.take() {
                pump(o, buf.clone());
            }
            if let Some(e) = child.stderr.take() {
                pump(e, buf.clone());
            }
            let limit = p["outputByteLimit"].as_u64().unwrap_or(1_000_000) as usize;
            let mut next = engine.next_term.lock().map_err(|e| e.to_string())?;
            let id = format!("term-{}", *next);
            *next += 1;
            engine
                .terms
                .lock()
                .map_err(|e| e.to_string())?
                .insert(id.clone(), Term { child, buf, limit });
            Ok(json!({ "terminalId": id }))
        }
        "terminal/output" => {
            let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
            let mut terms = engine.terms.lock().map_err(|e| e.to_string())?;
            let t = terms.get_mut(id).ok_or("terminal desconocido")?;
            let data = t.buf.lock().map(|g| g.clone()).unwrap_or_default();
            let truncated = data.len() > t.limit;
            let slice = if truncated {
                &data[data.len() - t.limit..]
            } else {
                &data[..]
            };
            let output = String::from_utf8_lossy(slice).to_string();
            let exit = match t.child.try_wait() {
                Ok(Some(s)) => json!({ "exitCode": s.code(), "signal": null }),
                _ => Value::Null,
            };
            Ok(json!({ "output": output, "truncated": truncated, "exitStatus": exit }))
        }
        "terminal/wait_for_exit" => {
            let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
            let mut terms = engine.terms.lock().map_err(|e| e.to_string())?;
            let t = terms.get_mut(id).ok_or("terminal desconocido")?;
            let s = loop {
                if let Some(s) = t.child.try_wait().map_err(|e| e.to_string())? {
                    break s;
                }
                if engine.cancel.load(Ordering::SeqCst) {
                    break terminate_child(&mut t.child).map_err(|e| e.to_string())?;
                }
                thread::sleep(Duration::from_millis(40));
            };
            thread::sleep(Duration::from_millis(80));
            Ok(json!({ "exitCode": s.code(), "signal": null }))
        }
        "terminal/kill" => {
            let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
            let mut terms = engine.terms.lock().map_err(|e| e.to_string())?;
            let t = terms.get_mut(id).ok_or("terminal desconocido")?;
            let _ = terminate_child(&mut t.child);
            Ok(json!({}))
        }
        "terminal/release" => {
            let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
            if let Ok(mut terms) = engine.terms.lock() {
                if let Some(mut t) = terms.remove(id) {
                    let _ = terminate_child(&mut t.child);
                }
            }
            Ok(json!({}))
        }
        other => Err(format!("método no soportado: {other}")),
    }
}

/// Petición con espera: el hilo lector único responde por `pending` (nada más consume stdout).
fn request(engine: &Arc<Engine>, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
    let id = next_id(engine);
    let (tx, rx) = mpsc::channel();
    engine
        .pending
        .lock()
        .map_err(|e| e.to_string())?
        .insert(id, tx);
    if let Err(e) = send_request(&engine.stdin, id, method, params) {
        if let Ok(mut p) = engine.pending.lock() {
            p.remove(&id);
        }
        return Err(e);
    }
    match rx.recv_timeout(timeout) {
        Ok(msg) => {
            if let Some(err) = msg.get("error") {
                return Err(format!("{method} falló: {err}"));
            }
            Ok(msg["result"].clone())
        }
        Err(_) => {
            if let Ok(mut p) = engine.pending.lock() {
                p.remove(&id);
            }
            Err(format!("{method}: el motor no respondió a tiempo"))
        }
    }
}

/// Hilo lector: respuestas a `pending`; notificaciones/peticiones del motor al frontend.
fn reader(app: AppHandle, stdout: ChildStdout, engine: Arc<Engine>) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Ok(msg): Result<Value, _> = serde_json::from_str(line.trim()) else {
            continue;
        };
        if msg.get("method").is_some() {
            let method = msg["method"].as_str().unwrap_or("").to_string();
            if let Some(id) = msg.get("id").cloned() {
                // Petición del motor (permiso, archivos, terminal): responde el cliente.
                let params = msg["params"].clone();
                let reply: Result<Value, String> = if method.contains("permission") {
                    let allow = *engine.auto_allow_ref().lock().unwrap_or_else(|e| e.into_inner());
                    let options = params["options"].as_array().cloned().unwrap_or_default();
                    let pick = |kinds: &[&str]| {
                        options.iter().find_map(|o| {
                            let kind = o["kind"].as_str().unwrap_or("");
                            if kinds.contains(&kind) {
                                o["optionId"].as_str().map(str::to_owned)
                            } else {
                                None
                            }
                        })
                    };
                    let chosen = if allow {
                        pick(&["allow_once", "allow_always"])
                    } else {
                        pick(&["reject_once", "reject_always"])
                    };
                    let outcome = match chosen {
                        Some(option_id) => {
                            json!({ "outcome": "selected", "optionId": option_id })
                        }
                        None => json!({ "outcome": "cancelled" }),
                    };
                    let tool = params["toolCall"]["title"].as_str().unwrap_or("").to_string();
                    let _ = app.emit(
                        "acp:permission",
                        json!({ "method": method, "allowed": allow, "tool": tool }),
                    );
                    // La respuesta ACP envuelve el outcome en `outcome` (doble nivel).
                    Ok(json!({ "outcome": outcome }))
                } else if method == "fs/read_text_file" {
                    fs_read(&params)
                } else if method == "fs/write_text_file" {
                    fs_write(&params)
                } else if method == "_kiro/terminal/shell_type" {
                    Ok(json!({ "shellType": if cfg!(windows) { "cmd" } else { "bash" } }))
                } else if method.starts_with("terminal/") {
                    terminal(&engine, &method, &params)
                } else {
                    Err(format!("método no soportado: {method}"))
                };
                let _ = match reply {
                    Ok(result) => {
                        send_line(&engine.stdin, &json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                    Err(e) => send_line(
                        &engine.stdin,
                        &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": e } }),
                    ),
                };
            } else if method == "session/update" {
                let u = &msg["params"]["update"];
                match u["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => {
                        let _ = app.emit("acp:chunk", json!({ "text": u["content"]["text"].clone() }));
                    }
                    Some("agent_thought_chunk") => {
                        let _ = app.emit("acp:thought", json!({ "text": u["content"]["text"].clone() }));
                    }
                    Some("tool_call") | Some("tool_call_update") => {
                        let _ = app.emit("acp:tool", u.clone());
                    }
                    Some("usage_update") => {
                        let _ = app.emit("acp:usage", u.clone());
                    }
                    _ => {}
                }
            }
        } else if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            if let Ok(mut p) = engine.pending.lock() {
                if let Some(tx) = p.remove(&id) {
                    let _ = tx.send(msg);
                }
            }
        }
    }
    let _ = app.emit("acp:disconnected", json!({}));
}

fn spawn_engine(handle: &AppHandle, state: &AppState) -> Result<Arc<Engine>, String> {
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    if let Some(e) = guard.as_ref() {
        return Ok(e.clone());
    }
    let (bin, args) = engine_cmd();
    let mut child = Command::new(&bin)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            format!(
                "no se pudo arrancar «{bin}»: {e}. Instala kiro-cli o define REAL_ACP_CMD \
                 (p. ej. REAL_ACP_CMD=\"python3 scripts/fake-acp-agent.py\")."
            )
        })?;
    let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("el motor no abrió stdin")?));
    let stdout = child.stdout.take().ok_or("el motor no abrió stdout")?;
    let engine = Arc::new(Engine {
        child: Mutex::new(child),
        stdin,
        session: Mutex::new(None),
        pending: Arc::new(Mutex::new(HashMap::new())),
        next_id: Mutex::new(1),
        terms: Mutex::new(HashMap::new()),
        next_term: Mutex::new(0),
        cancel: Arc::new(AtomicBool::new(false)),
        auto_allow: state.auto_allow.clone(),
    });
    thread::spawn({
        let app = handle.clone();
        let engine = engine.clone();
        move || reader(app, stdout, engine)
    });

    let fail = |e: String, engine: &Arc<Engine>| -> String {
        if let Ok(mut c) = engine.child.lock() {
            let _ = c.kill();
        }
        e
    };

    request(
        &engine,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL,
            "clientCapabilities": {
                "fs": { "readTextFile": true, "writeTextFile": true },
                "terminal": true,
                "session": { "compaction": {} },
            },
            "clientInfo": {
                "name": "real-cli-desktop",
                "title": "Real CLI (Desktop)",
                "version": env!("CARGO_PKG_VERSION"),
            },
        }),
        Duration::from_secs(30),
    )
    .map_err(|e| fail(format!("initialize: {e}"), &engine))?;

    let mcp = if env::var("REAL_DESKTOP_TOOLS").as_deref() == Ok("0") {
        json!([])
    } else {
        jarvis_mcp_entry(&state.cwd)
    };
    let res = request(
        &engine,
        "session/new",
        json!({ "cwd": state.cwd.clone(), "mcpServers": mcp }),
        Duration::from_secs(90),
    )
    .map_err(|e| fail(format!("session/new: {e}"), &engine))?;
    let sid = res["sessionId"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| fail("session/new no devolvió sessionId".to_string(), &engine))?;
    *engine.session.lock().map_err(|e| e.to_string())? = Some(sid);

    *guard = Some(engine.clone());
    Ok(engine)
}

#[tauri::command]
fn acp_send(handle: AppHandle, text: String) -> Result<(), String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("mensaje vacío".to_string());
    }
    thread::spawn(move || {
        let state = handle.state::<AppState>();
        match spawn_engine(&handle, &state) {
            Ok(engine) => {
                engine.cancel.store(false, Ordering::SeqCst);
                let sid = engine
                    .session
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_default();
                let id = next_id(&engine);
                let (tx, rx) = mpsc::channel();
                if let Ok(mut p) = engine.pending.lock() {
                    p.insert(id, tx);
                }
                let params = json!({
                    "sessionId": sid,
                    "prompt": [{ "type": "text", "text": text }],
                });
                if let Err(e) = send_request(&engine.stdin, id, "session/prompt", params) {
                    let _ = handle.emit("acp:error", json!({ "message": e }));
                    return;
                }
                match rx.recv_timeout(Duration::from_secs(900)) {
                    Ok(msg) if msg.get("error").is_some() => {
                        let _ = handle.emit(
                            "acp:error",
                            json!({ "message": format!("session/prompt falló: {}", msg["error"]) }),
                        );
                    }
                    Ok(msg) => {
                        let stop = msg["result"]["stopReason"]
                            .as_str()
                            .unwrap_or("end_turn")
                            .to_string();
                        let _ = handle.emit("acp:done", json!({ "stopReason": stop }));
                    }
                    Err(_) => {
                        let _ = handle.emit(
                            "acp:error",
                            json!({ "message": "el motor no respondió a tiempo" }),
                        );
                    }
                }
            }
            Err(e) => {
                let _ = handle.emit("acp:error", json!({ "message": e }));
            }
        }
    });
    Ok(())
}

#[tauri::command]
fn acp_cancel(state: State<'_, AppState>) -> Result<(), String> {
    let engine = state
        .engine
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or("no hay sesión activa")?;
    engine.cancel.store(true, Ordering::SeqCst);
    let sid = engine
        .session
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .ok_or("no hay sesión")?;
    send_notification(&engine.stdin, "session/cancel", json!({ "sessionId": sid }))
}

#[tauri::command]
fn engine_alive(state: State<'_, AppState>) -> bool {
    let Some(engine) = state.engine.lock().ok().and_then(|g| g.clone()) else {
        return false;
    };
    engine
        .child
        .lock()
        .ok()
        .and_then(|mut c| c.try_wait().ok())
        .map(|w| w.is_none())
        .unwrap_or(false)
}

#[tauri::command]
fn status_read() -> Result<Value, String> {
    let text = fs::read_to_string(status_file())
        .map_err(|e| format!("{}: {e}", status_file().display()))?;
    serde_json::from_str(&text).map_err(|e| format!("status.json ilegible: {e}"))
}

#[tauri::command]
fn agents_list() -> Vec<Value> {
    let mut items: Vec<Value> = fs::read_dir(subagents_dir())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let id = n.strip_suffix(".json")?.to_string();
                    if id.ends_with(".spec") {
                        return None;
                    }
                    let v: Value =
                        serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok()?;
                    if !v["id"].is_string() {
                        return None;
                    }
                    Some(json!({
                        "id": v["id"].clone(),
                        "name": v.get("name").cloned().unwrap_or(json!("")),
                        "kind": v.get("kind").cloned().unwrap_or(json!("")),
                        "model": v.get("model").cloned().unwrap_or(json!("")),
                        "status": v.get("status").cloned().unwrap_or(json!("?")),
                        "task": v.get("task").cloned().unwrap_or(json!("")),
                        "started": v.get("started").cloned().unwrap_or(json!(0)),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    items.sort_by(|a, b| {
        b["started"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["started"].as_u64().unwrap_or(0))
    });
    items.truncate(12);
    items
}

#[tauri::command]
fn project_dir(state: State<'_, AppState>) -> String {
    state.cwd.clone()
}

#[tauri::command]
fn set_auto_allow(state: State<'_, AppState>, allow: bool) {
    *state.auto_allow.lock().unwrap_or_else(|e| e.into_inner()) = allow;
}

#[tauri::command]
fn app_info(state: State<'_, AppState>) -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "project": state.cwd,
        "engine": engine_cmd().0,
    })
}

fn main() {
    let cwd = env::var("REAL_DESKTOP_CWD").ok().or_else(|| {
        env::current_dir().ok().map(|p| p.display().to_string())
    }).unwrap_or_else(|| ".".to_string());
    let auto_allow = Arc::new(Mutex::new(
        env::var("REAL_DESKTOP_AUTO_ALLOW")
            .map(|v| matches!(v.as_str(), "1" | "on" | "yes"))
            .unwrap_or(false),
    ));
    tauri::Builder::default()
        .manage(AppState {
            engine: Mutex::new(None),
            cwd,
            auto_allow,
        })
        .invoke_handler(tauri::generate_handler![
            acp_send,
            acp_cancel,
            engine_alive,
            status_read,
            agents_list,
            project_dir,
            set_auto_allow,
            app_info,
        ])
        .run(tauri::generate_context!())
        .expect("error al arrancar Real CLI");
}
