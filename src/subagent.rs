// Subagentes de jarvis-code: cada uno es una sesion nueva del agente ACP del motor elegido, con su propio contexto.
// Se usan desde la herramienta `subagent` del servidor MCP. Los de solo lectura no reciben write, edit, bash ni codemode.
// En primer plano corren dentro del proceso que los pide (varios a la vez con `tasks`); en segundo
// plano cada uno tiene su proceso (`real --subagent-run <id>`) y sobrevive al servidor MCP que lo lanzo.
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const COMMON: &str = "You are a subagent of jarvis-code, working for a parent agent called \"lider\". You see nothing of its conversation, only the task below and the messages you receive later in this same session. Use the tools of the jarvis MCP server (read, list, glob, grep and so on). Use the message tool with {\"to\":\"<id-or-name>\",\"text\":\"...\"} to ask another agent for data, hand off a piece of work or report a result; use \"lider\" for the orchestrator and \"todos\" to broadcast a rule change. No greetings, thanks or courtesy messages: communicate only when there is data, a handoff or an error to report. After three exchanges with the same agent about the same point, escalate to \"lider\" instead of looping. When you finish the task, end your turn with a short report: it reaches lider automatically. Your session stays alive waiting for messages; when there is nothing left to do, say so plainly and wait. Never rely on your training knowledge for versions, APIs, commands, configuration or setup steps. Before writing or changing code, search the web for the current documentation and the latest stable versions (duckduckgo, context7, fetch and gitmcp MCP servers, or webfetch), look up how the thing is implemented today, and follow what you find even when it contradicts what you remember. If a command or API fails, search the exact error before trying anything else. List the sources and versions you used when you finish. Finish with a concise final answer: it is the only thing the parent receives. Give file paths and line numbers when you refer to code.";
const EXPLORE: &str = " Role EXPLORE: read-only. Search and read the code to answer the question. Never change files or run commands that modify anything.";
const REVIEW: &str = " Role REVIEW: read-only. Review the code or changes named in the task and report bugs, risks and missing tests, most important first. Never change files.";
const GENERAL: &str = " Role GENERAL: you may edit files and run commands to complete the task. Verify your work by running the relevant build or tests, and report what you changed.";

/// Frenos del equipo: maximo de intercambios directos entre dos agentes, turnos por subagente,
/// inactividad antes de cerrar la sesion y agentes trabajando a la vez. Los ajusta el usuario con
/// variables de entorno.
fn env_num(name: &str, default: u64, max: u64) -> u64 {
    env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
        .min(max)
}

fn max_hops() -> u64 {
    env_num("JARVIS_MAX_HOPS", 3, 10)
}

fn max_turns() -> usize {
    env_num("JARVIS_SUB_TURNS", 12, 60) as usize
}

fn idle_secs() -> u64 {
    env_num("JARVIS_SUB_IDLE", 600, 86_400)
}

/// Subagentes trabajando a la vez en una misma sesion de Real (JARVIS_SUB_MAX, 8 por defecto).
pub fn max_parallel() -> usize {
    env_num("JARVIS_SUB_MAX", 8, 32) as usize
}

fn default_timeout() -> u64 {
    env_num("JARVIS_SUB_TIMEOUT", 600, 3600)
}

const MAX_TASKS: usize = 16;

static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_TMP: AtomicU32 = AtomicU32::new(1);
static META_LOCK: Mutex<()> = Mutex::new(());
static KEY: OnceLock<String> = OnceLock::new();

/// Archivo donde cada subagente deja lo que va haciendo; el CLI lo lee para mostrarlo en vivo.
pub fn live_path() -> PathBuf {
    home().join(".jarvis").join("subagents-live.log")
}

pub(crate) fn live(label: &str, line: &str) {
    let clean: String = line
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let p = live_path();
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{label}\t{clean}");
    }
}

// ----- registro de subagentes: cada uno con su propio chat y su resultado -----

#[derive(Clone)]
pub struct SubInfo {
    pub id: String,
    /// Nombre de rol que le dio el orquestador ("backend", "tests"): es lo que ve el usuario.
    pub name: String,
    pub kind: String,
    pub model: String,
    pub status: String,
    pub started: u64,
    /// Primera linea de su tarea, corta, para el panel.
    pub task: String,
}

impl SubInfo {
    /// El nombre con el que se muestra y con el que se le puede escribir.
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

fn home() -> PathBuf {
    #[cfg(test)]
    {
        return tests::home();
    }
    #[allow(unreachable_code)]
    env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Carpeta con un archivo por subagente: <id>.json (estado), <id>.chat.log (su chat),
/// <id>.result.txt (respuesta final), <id>.notify (aviso pendiente), <id>.stop (parar),
/// <id>.msg (buzon) y <id>.spec.json (la tarea de uno de segundo plano).
pub fn dir() -> PathBuf {
    home().join(".jarvis").join("subagents")
}

fn model_path() -> PathBuf {
    home().join(".jarvis").join("subagent-model")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn stamp() -> String {
    let s = now_ms() / 1000;
    format!("{:02}:{:02}:{:02}", (s / 3600) % 24, (s / 60) % 60, s % 60)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Reserva un id libre creando su <id>.json con create_new: dos procesos que lanzan a la vez
/// (servidor MCP, puente de codemode, /sub) nunca se quedan con el mismo.
fn new_id(kind: &str) -> String {
    let safe: String = kind
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let _ = fs::create_dir_all(dir());
    loop {
        let n = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let id = format!("{safe}-{}-{n}", now_ms() % 1_000_000);
        let made = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir().join(format!("{id}.json")));
        match made {
            Ok(_) => return id,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return id,
        }
    }
}

// ----- sesion de Real a la que pertenece cada agente -----

/// Lo llama el CLI al arrancar: su pid es la clave de la sesion (la misma que recibe su servidor
/// MCP en JARVIS_ORCH_KEY). Sin esto, un Real abierto desde el bash de otro heredaria la del padre.
pub fn set_session_key(key: &str) {
    let _ = KEY.set(key.to_string());
}

/// Clave de la sesion de Real para la que trabaja este proceso. Separa los agentes, avisos y
/// mensajes de dos ventanas de Real abiertas a la vez.
pub fn session_key() -> String {
    if let Some(k) = KEY.get() {
        return k.clone();
    }
    let var = |k: &str| {
        env::var(k)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    var("JARVIS_ORCH_KEY")
        .or_else(|| var("JARVIS_LEAD_KEY"))
        .or_else(|| var("JARVIS_TEAM"))
        .unwrap_or_else(|| std::process::id().to_string())
}

fn orch_of(m: &Value) -> String {
    m["orch"].as_str().unwrap_or("").to_string()
}

/// Un agente es de esta sesion si lo lanzo ella. Los registros antiguos (sin clave) se ven en todas.
fn mine(m: &Value) -> bool {
    let o = orch_of(m);
    o.is_empty() || o == session_key()
}

// ----- estado en disco -----

fn write_atomic(p: &Path, text: &str) -> std::io::Result<()> {
    let tmp = p.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::SeqCst)
    ));
    fs::write(&tmp, text)?;
    // Un lector nunca ve el archivo a medias. Si el rename falla (Windows con el archivo abierto
    // por otro proceso), se escribe directo.
    if fs::rename(&tmp, p).is_err() {
        let r = fs::write(p, text);
        let _ = fs::remove_file(&tmp);
        return r;
    }
    Ok(())
}

fn write_meta(id: &str, m: &Value) {
    let _ = write_atomic(
        &dir().join(format!("{id}.json")),
        &serde_json::to_string_pretty(m).unwrap_or_default(),
    );
}

fn meta(id: &str) -> Option<Value> {
    fs::read_to_string(dir().join(format!("{id}.json")))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|v| v["id"].is_string())
}

/// Lee, cambia y guarda el estado de un agente sin que dos hilos se pisen.
fn update_meta(id: &str, f: impl FnOnce(&mut Value)) -> bool {
    let _g = META_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut m) = meta(id) else { return false };
    f(&mut m);
    write_meta(id, &m);
    true
}

fn file(id: &str, ext: &str) -> PathBuf {
    dir().join(format!("{id}.{ext}"))
}

// ----- buzones: los agentes se escriben entre ellos y al lider -----

fn inbox_path(id: &str) -> PathBuf {
    file(id, "msg")
}

fn lead_inbox(key: &str) -> PathBuf {
    dir().join(format!("lider-{key}.msg"))
}

fn hops_path(from: &str, to: &str) -> PathBuf {
    dir().join(format!(".hops-{from}-{to}"))
}

/// Sesion a cuyo lider escribe `from`: la del agente que manda, o la de este proceso.
fn lead_key_for(from: &str) -> String {
    if valid_id(from) {
        if let Some(m) = meta(from) {
            let o = orch_of(&m);
            if !o.is_empty() {
                return o;
            }
        }
    }
    session_key()
}

/// Entrega un mensaje a un subagente, al lider o a todos los que siguen vivos.
/// `from` es el id del subagente, el nombre del companero o "lider".
pub fn send_message(to: &str, from: &str, text: &str) -> Result<String, String> {
    let to = to.trim();
    let text = text.trim();
    if text.is_empty() {
        return Err("el mensaje esta vacio".to_string());
    }
    if text.len() > 20_000 {
        return Err("el mensaje pasa de 20000 caracteres".to_string());
    }
    if !valid_id(from) && from != "lider" {
        return Err(format!("remitente invalido: {from}"));
    }
    let _ = fs::create_dir_all(dir());
    if to.eq_ignore_ascii_case("todos") || to == "*" {
        let key = lead_key_for(from);
        let mut n = 0usize;
        for (id, m) in metas() {
            let same = orch_of(&m).is_empty() || orch_of(&m) == key;
            if id != from && same && reads_inbox(&m) {
                append_inbox(&inbox_path(&id), from, text)?;
                n += 1;
            }
        }
        return Ok(format!("mensaje difundido a {n} subagente(s) activo(s)"));
    }
    if to == "lider" {
        if from == "lider" {
            return Err("el lider no se escribe a si mismo".to_string());
        }
        append_inbox(&lead_inbox(&lead_key_for(from)), from, text)?;
        return Ok("mensaje entregado a lider".to_string());
    }
    let to = peer_id(to, from);
    if !valid_id(&to) {
        return Err(format!(
            "destinatario invalido: {to} (usa el id o el nombre de un subagente activo, \"lider\" o \"todos\")"
        ));
    }
    let m = meta(&to).ok_or_else(|| format!("no existe el subagente {to}"))?;
    let st = m["status"].as_str().unwrap_or("?").to_string();
    if !is_live_status(&st) {
        return Err(format!("{to} esta {st} y ya no recibe mensajes"));
    }
    if m["background"].as_bool() != Some(true) {
        return Err(format!(
            "{to} corre en primer plano y no lee mensajes: su respuesta llega al terminar. Para hablar con un agente lanzalo con background:true"
        ));
    }
    allow_hop(from, &to)?;
    append_inbox(&inbox_path(&to), from, text)?;
    Ok(if st == "corriendo" {
        format!("mensaje entregado a {to}; lo leera al terminar el turno que tiene en marcha")
    } else {
        format!("mensaje entregado a {to}")
    })
}

/// El id real de un destinatario: acepta el id o el nombre de rol que le puso el orquestador.
fn peer_id(to: &str, from: &str) -> String {
    if valid_id(to) && meta(to).is_some() {
        return to.to_string();
    }
    let key = lead_key_for(from);
    let want = to.trim().to_lowercase();
    for (id, m) in metas() {
        let same = orch_of(&m).is_empty() || orch_of(&m) == key;
        if !same || id == from {
            continue;
        }
        let name = m["name"].as_str().unwrap_or("");
        if !name.is_empty() && (name.eq_ignore_ascii_case(&want) || id.eq_ignore_ascii_case(&want))
        {
            return id;
        }
    }
    to.trim().to_string()
}

/// El usuario escribio al orquestador mientras los agentes trabajan: la instruccion nueva se
/// reenvia a cada uno de los que siguen vivos, para que la apliquen sin esperar al siguiente turno.
pub fn broadcast_user(text: &str) -> usize {
    let text = text.trim();
    if text.is_empty() {
        return 0;
    }
    // El CLI avisa en cuanto el usuario escribe y vuelve a avisar al entregar el mensaje: el
    // mismo texto no se manda dos veces.
    {
        let mut last = LAST_BCAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, at)) = last.as_ref() {
            if t == text && at.elapsed() < Duration::from_secs(300) {
                return 0;
            }
        }
        *last = Some((text.to_string(), Instant::now()));
    }
    let key = session_key();
    let mut n = 0usize;
    for (id, m) in metas() {
        let same = orch_of(&m).is_empty() || orch_of(&m) == key;
        if !same || !reads_inbox(&m) {
            continue;
        }
        let msg = format!(
            "[El usuario escribio al orquestador, aviso automatico] Aplica esto a tu parte sin repetir lo ya hecho; si cambia el alcance de tu tarea, deja de hacer lo que quede fuera y dilo en tu informe:\n{text}"
        );
        if append_inbox(&inbox_path(&id), "lider", &msg).is_ok() {
            n += 1;
        }
    }
    n
}

fn reads_inbox(m: &Value) -> bool {
    is_live_status(m["status"].as_str().unwrap_or("")) && m["background"].as_bool() == Some(true)
}

fn append_inbox(p: &Path, from: &str, text: &str) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .map_err(|e| e.to_string())?;
    writeln!(
        f,
        "{}",
        json!({ "from": from, "text": text, "at": stamp() })
    )
    .map_err(|e| e.to_string())
}

/// Maximo de rebotes entre dos agentes; pasado ese numero se escala al lider.
fn allow_hop(from: &str, to: &str) -> Result<(), String> {
    if from == "lider" || to == "lider" {
        return Ok(());
    }
    let p = hops_path(from, to);
    let now = now_ms();
    let (mut n, at) = fs::read_to_string(&p)
        .ok()
        .and_then(|t| {
            let mut it = t.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .unwrap_or((0u64, now));
    if now.saturating_sub(at) > 900_000 {
        n = 0;
    }
    n += 1;
    let _ = fs::write(&p, format!("{n} {now}"));
    if n > max_hops() {
        return Err(format!(
            "demasiados intercambios con {to} ({n}); escala la decision a \"lider\" en vez de seguir"
        ));
    }
    Ok(())
}

/// Vacia un buzon. Primero se renombra y luego se lee: un mensaje que llega a la vez cae en un
/// archivo nuevo en lugar de perderse entre la lectura y el borrado.
fn take_inbox(p: &Path) -> Vec<(String, String)> {
    if !p.exists() {
        return Vec::new();
    }
    let taken = p.with_extension(format!(
        "taken-{}-{}",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::SeqCst)
    ));
    let text = if fs::rename(p, &taken).is_ok() {
        let t = fs::read_to_string(&taken).unwrap_or_default();
        let _ = fs::remove_file(&taken);
        t
    } else {
        let t = fs::read_to_string(p).unwrap_or_default();
        let _ = fs::remove_file(p);
        t
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|v| {
            (
                v["from"].as_str().unwrap_or("?").to_string(),
                v["text"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

pub fn take_messages(id: &str) -> Vec<(String, String)> {
    if !valid_id(id) {
        return Vec::new();
    }
    take_inbox(&inbox_path(id))
}

/// Mensajes que los subagentes dejaron al orquestador de esta sesion; los consume el CLI.
pub fn take_lead_messages() -> Vec<(String, String)> {
    take_inbox(&lead_inbox(&session_key()))
}

fn set_status(id: &str, status: &str) {
    update_meta(id, |m| m["status"] = json!(status));
}

fn write_result(id: &str, text: &str) {
    let _ = write_atomic(&file(id, "result.txt"), text);
}

fn notify(id: &str) {
    let _ = fs::write(file(id, "notify"), "1");
}

fn stop_requested(id: &str) -> bool {
    file(id, "stop").exists()
}

/// Hay subagentes trabajando: el CLI muestra su actividad en vivo aunque no haya turno abierto.
pub fn any_running() -> bool {
    list().iter().any(|s| s.status == "corriendo")
}

fn running_count() -> usize {
    list().iter().filter(|s| s.status == "corriendo").count()
}

/// Hay algo que entregar al orquestador: un resultado de segundo plano o un mensaje para el lider.
/// El CLI lo consulta mientras espera al usuario para entregarlo sin que tenga que escribir nada.
pub fn has_pending() -> bool {
    if fs::metadata(lead_inbox(&session_key()))
        .map(|m| m.len() > 0)
        .unwrap_or(false)
    {
        return true;
    }
    let Ok(rd) = fs::read_dir(dir()) else {
        return false;
    };
    rd.flatten().any(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        n.strip_suffix(".notify")
            .and_then(meta)
            .is_some_and(|m| mine(&m))
    })
}

fn is_live_status(s: &str) -> bool {
    matches!(s, "corriendo" | "esperando")
}

/// Vivo o esperando turno dentro de un lote.
fn is_active(s: &str) -> bool {
    is_live_status(s) || s == "en cola"
}

/// Deja un agente en estado terminal y mata su proceso ACP (y el que lo conduce) si siguen vivos.
fn deactivate(id: &str, reason: &str) {
    release_claims(id);
    let _ = fs::write(file(id, "stop"), "1");
    let Some(m) = meta(id) else { return };
    if is_active(m["status"].as_str().unwrap_or("")) {
        let me = std::process::id();
        // Primero el proceso que lo conduce (si es de segundo plano) y luego el agente ACP.
        for k in ["runner", "pid"] {
            let pid = m[k].as_u64().unwrap_or(0) as u32;
            if pid > 0 && pid != me {
                crate::team::kill_tree(pid);
            }
        }
        update_meta(id, |m| {
            m["status"] = json!("detenido");
            m["ended"] = json!(now_ms());
        });
        let p = file(id, "result.txt");
        let old = fs::read_to_string(&p).unwrap_or_default();
        let _ = fs::write(&p, format!("{old}\n[{reason}]"));
    }
    let _ = fs::remove_file(file(id, "notify"));
    let _ = fs::remove_file(file(id, "spec.json"));
}

/// Al cerrar Real: ningun agente de ESTA sesion debe quedar activo. Los de otra ventana de Real
/// abierta a la vez no se tocan.
pub fn shutdown_all() {
    let key = session_key();
    for (id, m) in metas() {
        if is_active(m["status"].as_str().unwrap_or("")) && orch_of(&m) == key {
            deactivate(&id, "detenido al cerrar Real");
        }
    }
    let _ = fs::remove_file(lead_inbox(&key));
}

/// Cuando el proceso que aloja agentes en primer plano se va (el motor cierra el servidor MCP),
/// sus agentes ACP no deben quedar huerfanos.
pub fn shutdown_owned() {
    let me = std::process::id() as u64;
    for (id, m) in metas() {
        if is_active(m["status"].as_str().unwrap_or(""))
            && m["owner"].as_u64() == Some(me)
            && m["background"].as_bool() != Some(true)
        {
            deactivate(&id, "detenido: se cerro el proceso que lo esperaba");
        }
    }
}

/// Al arrancar: los agentes vivos cuyo proceso o cuyo Real ya no existen se cierran (cierre
/// abrupto o crash). Mira todas las sesiones, pero solo toca lo que quedo sin dueno.
pub fn sweep_stale() {
    for (id, m) in metas() {
        if !is_active(m["status"].as_str().unwrap_or("")) {
            continue;
        }
        let owner = m["owner"].as_u64().unwrap_or(0) as u32;
        let lead: u32 = orch_of(&m).parse().unwrap_or(0);
        let owner_ok = owner != 0 && crate::team::alive(owner);
        let lead_ok = lead == 0 || crate::team::alive(lead);
        if owner_ok && lead_ok {
            continue;
        }
        deactivate(&id, "detenido: el Real que lo lanzo ya no existe");
    }
    if let Ok(rd) = fs::read_dir(dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let dead_lead = n
                .strip_prefix("lider-")
                .and_then(|r| r.strip_suffix(".msg"))
                .and_then(|k| k.parse::<u32>().ok())
                .is_some_and(|pid| !crate::team::alive(pid));
            let old_hops = n.starts_with(".hops-")
                && e.metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|d| d > Duration::from_secs(3600));
            if dead_lead || old_hops || n.contains(".tmp-") || n.contains(".taken-") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

const FILES: [&str; 7] = [
    "json",
    "chat.log",
    "result.txt",
    "notify",
    "stop",
    "msg",
    "spec.json",
];

/// Borra los registros de agentes ya terminados de esta sesion (y los de sesiones que ya no
/// existen). Los activos se respetan.
pub fn clear() -> String {
    let mut n = 0usize;
    for (id, m) in metas() {
        if is_active(m["status"].as_str().unwrap_or("")) {
            continue;
        }
        let lead: u32 = orch_of(&m).parse().unwrap_or(0);
        if !mine(&m) && lead != 0 && crate::team::alive(lead) {
            continue;
        }
        for ext in FILES {
            let _ = fs::remove_file(file(&id, ext));
        }
        n += 1;
    }
    format!("borrados {n} registros de agentes inactivos")
}

fn register(id: &str, spec: &Spec, background: bool) {
    let _ = fs::create_dir_all(dir());
    let task: String = spec
        .prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(160)
        .collect();
    write_meta(
        id,
        &json!({
            "id": id,
            "kind": spec.kind,
            "model": spec.model.as_deref().unwrap_or(""),
            "effort": spec.effort.as_deref().unwrap_or(""),
            "status": "corriendo",
            "started": now_ms(),
            "background": background,
            "owner": std::process::id(),
            "orch": session_key(),
            "pid": 0,
            "tools": 0,
            "task": task,
            "name": spec.name,
            "scope": spec.scope,
        }),
    );
}

/// Suelta los reclamos de archivos de un agente que termina o se para: sus rutas quedan libres
/// para el siguiente que las necesite.
fn release_claims(id: &str) {
    if let Some(m) = meta(id) {
        let name = m["name"].as_str().unwrap_or("");
        if !name.is_empty() {
            crate::claims::release_agent(name);
        }
    }
    crate::claims::release_agent(id);
}

/// Cierra un subagente: estado final y respuesta.
pub fn finish(id: &str, ok: bool, text: &str) {
    release_claims(id);
    // Si pidio parar (fichero <id>.stop), el estado final es "detenido", no "fallo".
    let stopped = stop_requested(id);
    let done = update_meta(id, |m| {
        m["status"] = json!(if stopped {
            "detenido"
        } else if ok {
            "listo"
        } else {
            "fallo"
        });
        m["ended"] = json!(now_ms());
        m["pid"] = json!(0);
    });
    if done {
        write_result(id, text);
    }
    let _ = fs::remove_file(file(id, "spec.json"));
}

fn result_text(id: &str) -> String {
    fs::read_to_string(file(id, "result.txt")).unwrap_or_else(|_| "(sin texto)".to_string())
}

fn tail(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut i = s.len() - n;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    format!("[... resultado anterior recortado ...]\n{}", &s[i..])
}

/// Todos los registros de la carpeta, de cualquier sesion.
fn metas() -> Vec<(String, Value)> {
    fs::read_dir(dir())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let id = n.strip_suffix(".json")?.to_string();
                    if id.ends_with(".spec") || !valid_id(&id) {
                        return None;
                    }
                    let m = meta(&id)?;
                    Some((id, m))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Subagentes de esta sesion de Real, el mas nuevo primero.
pub fn list() -> Vec<SubInfo> {
    let mut out: Vec<SubInfo> = metas()
        .into_iter()
        .filter(|(_, m)| mine(m))
        .map(|(id, m)| SubInfo {
            kind: m["kind"].as_str().unwrap_or("?").to_string(),
            name: m["name"].as_str().unwrap_or("").to_string(),
            model: m["model"].as_str().unwrap_or("").to_string(),
            status: m["status"].as_str().unwrap_or("?").to_string(),
            started: m["started"].as_u64().unwrap_or(0),
            task: m["task"].as_str().unwrap_or("").to_string(),
            id,
        })
        .collect();
    out.sort_by(|a, b| b.started.cmp(&a.started).then_with(|| b.id.cmp(&a.id)));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

/// El chat completo de un subagente (recortado por el principio si es enorme).
pub fn chat_text(id: &str) -> String {
    if !valid_id(id) {
        return String::new();
    }
    match fs::read(file(id, "chat.log")) {
        Ok(b) => {
            let s = String::from_utf8_lossy(&b).to_string();
            if s.len() > 120_000 {
                let mut cut = s.len() - 120_000;
                while !s.is_char_boundary(cut) {
                    cut += 1;
                }
                let cut = s[cut..].find('\n').map(|i| cut + i + 1).unwrap_or(cut);
                format!("[... chat recortado ...]\n{}", &s[cut..])
            } else {
                s
            }
        }
        Err(_) => String::new(),
    }
}

fn chat_tail(id: &str, n: usize) -> String {
    let t = chat_text(id);
    let lines: Vec<&str> = t.lines().collect();
    let from = lines.len().saturating_sub(n);
    lines[from..].join("\n")
}

/// Una linea en el chat propio del subagente.
pub(crate) fn chat_line(id: &str, line: &str) {
    if !valid_id(id) {
        return;
    }
    let clean: String = line
        .chars()
        .map(|c| if c == '\r' { ' ' } else { c })
        .collect();
    let p = file(id, "chat.log");
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{}] {}", stamp(), clean);
    }
}

/// Resultados de subagentes de segundo plano de esta sesion terminados y aun no entregados.
/// Los consume.
/// Informe que entra en el contexto del orquestador: se acota la copia entregada (cabeza, aviso y
/// final), como hace gentle-shell; el fichero del resultado guarda el texto completo.
const REPORT_MAX_BYTES: usize = 16_384;
const REPORT_TAIL_BYTES: usize = 2_048;
/// Un resultado que llega más tarde que esto ya no se repite entero: la conversación pudo haberlo
/// consumido antes y repetirlo reabre estado viejo. Se anuncia en compacto y se puede pedir.
const STALE_COMPLETION_SECS: u64 = 90;

fn head_at_line(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut i = max;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    match s[..i].rfind('\n') {
        Some(j) if i - j <= 512 => s[..j].to_string(),
        _ => s[..i].to_string(),
    }
}

fn capped_report(id: &str, full: &str) -> String {
    if full.len() <= REPORT_MAX_BYTES {
        return full.to_string();
    }
    let first = head_at_line(full, REPORT_MAX_BYTES - REPORT_TAIL_BYTES);
    let last = tail(full, REPORT_TAIL_BYTES);
    format!(
        "{first}\n\n[informe recortado: {} de {} bytes. subagent {{\"action\":\"collect\",\"id\":\"{id}\"}} devuelve el texto completo]\n\n{last}",
        first.len(),
        full.len()
    )
}

pub fn take_notifications() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir()) else {
        return out;
    };
    for e in rd.filter_map(|e| e.ok()) {
        let n = e.file_name().to_string_lossy().to_string();
        let Some(id) = n.strip_suffix(".notify").map(String::from) else {
            continue;
        };
        let Some(m) = meta(&id) else {
            let _ = fs::remove_file(e.path());
            continue;
        };
        if !mine(&m) {
            continue;
        }
        // La edad se mide con la marca del aviso: un resultado que llega muy tarde no se repite
        // entero, porque la conversación pudo haberlo usado ya por collect.
        let age = e
            .metadata()
            .and_then(|md| md.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = fs::remove_file(e.path());
        let status = m["status"].as_str().unwrap_or("?").to_string();
        let model = m["model"].as_str().unwrap_or("").to_string();
        let full = result_text(&id);
        let body = if age > STALE_COMPLETION_SECS {
            format!(
                "{}\n\n[termin\u{f3} hace {} min y el aviso llega tarde: no lo repito entero. subagent {{\"action\":\"collect\",\"id\":\"{id}\"}} lo devuelve completo ({} bytes)]",
                head_at_line(&full, 400),
                age / 60,
                full.len()
            )
        } else {
            capped_report(&id, &full)
        };
        out.push(format!(
            "subagente {id} [{status}{}]\n{body}",
            if model.is_empty() {
                String::new()
            } else {
                format!(" · modelo {model}")
            }
        ));
    }
    out
}

/// Modelo por defecto de los subagentes: primero la config nueva, luego el fichero antiguo.
pub fn default_model() -> Option<String> {
    if let Some(m) = load_config()["default"]["model"].as_str() {
        if !m.is_empty() {
            return Some(m.to_string());
        }
    }
    fs::read_to_string(model_path())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn set_default_model(m: Option<&str>) -> std::io::Result<()> {
    set_config_slot("default", None, "model", m)
}

pub fn set_default_effort(e: Option<&str>) -> std::io::Result<()> {
    set_config_slot("default", None, "effort", e)
}

/// Fija (o borra con None) un valor de la config: en "default" o en agents.<kind>.
fn set_config_slot(
    kind: &str,
    agent: Option<&str>,
    key: &str,
    value: Option<&str>,
) -> std::io::Result<()> {
    let mut cfg = load_config();
    let slot = match agent {
        None => &mut cfg[kind],
        Some(a) => &mut cfg["agents"][a],
    };
    slot[key] = json!(value.unwrap_or(""));
    save_config(&cfg)
}

pub fn set_agent_model(kind: &str, m: Option<&str>) -> std::io::Result<()> {
    set_config_slot("agents", Some(kind), "model", m)
}

pub fn set_agent_effort(kind: &str, e: Option<&str>) -> std::io::Result<()> {
    set_config_slot("agents", Some(kind), "effort", e)
}

/// Config guardada por el usuario (tabla Agente | Modelo | Effort):
/// ~/.jarvis/subagent-config.json con { "default": {...}, "agents": { "explore": {...} } }.
fn config_path() -> PathBuf {
    home().join(".jarvis").join("subagent-config.json")
}

pub fn load_config() -> Value {
    fs::read_to_string(config_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "default": {}, "agents": {} }))
}

pub fn save_config(cfg: &Value) -> std::io::Result<()> {
    let _ = fs::create_dir_all(config_path().parent().unwrap_or(&home().join(".jarvis")));
    fs::write(
        config_path(),
        serde_json::to_string_pretty(cfg).unwrap_or_default(),
    )
}

/// Resuelve el modelo y el pensamiento de un subagente. Prioridad: lo que pide la llamada
/// (herramienta subagent) > lo configurado para ese agente > el valor por defecto global.
pub fn resolve(
    kind: &str,
    arg_model: Option<&str>,
    arg_effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let cfg = load_config();
    let ag = &cfg["agents"][kind];
    let pick =
        |arg: Option<&str>, specific: Option<&str>, global: Option<&str>| -> Option<String> {
            arg.map(String::from)
                .filter(|v| !v.is_empty())
                .or(specific.map(String::from).filter(|v| !v.is_empty()))
                .or(global.map(String::from).filter(|v| !v.is_empty()))
        };
    let model = pick(
        arg_model,
        ag["model"].as_str(),
        cfg["default"]["model"].as_str(),
    );
    let effort = pick(
        arg_effort,
        ag["effort"].as_str(),
        cfg["default"]["effort"].as_str(),
    );
    (model, effort)
}
pub fn catalog() -> Vec<(&'static str, &'static str)> {
    vec![
        ("explore", "solo lectura: busca y analiza codigo"),
        ("review", "solo lectura: revisa codigo y busca fallos"),
        ("general", "edita archivos y ejecuta comandos"),
    ]
}

pub(crate) fn profile(kind: &str) -> Option<(&'static str, bool)> {
    if let Some((_, body, ro)) = crate::ext::agent(kind) {
        let role: &'static str =
            Box::leak(format!(" Role {}: {}", kind.to_uppercase(), body).into_boxed_str());
        return Some((role, ro));
    }
    match kind {
        "explore" => Some((EXPLORE, true)),
        "review" => Some((REVIEW, true)),
        "general" => Some((GENERAL, false)),
        _ => None,
    }
}

// ----- conexion ACP con el motor -----

fn spawn_agent() -> Result<Child, String> {
    let mut last = format!("no encontre {}", crate::ext::backend_name());
    for b in crate::ext::backend_bins() {
        let mut c = Command::new(&b);
        c.envs(crate::ext::backend_env())
            .args(crate::ext::backend_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        #[cfg(unix)]
        {
            // Grupo propio: al parar se mata el agente con todo lo que lanzo (npx, node, servidores MCP).
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        match c.spawn() {
            Ok(ch) => return Ok(ch),
            Err(e) => last = format!("{}: {e}", b.display()),
        }
    }
    Err(last)
}

const STOPPED: &str = "detenido";
const TIMED_OUT: &str = "timeout del subagente";

fn shell_type() -> &'static str {
    if cfg!(windows) {
        "cmd"
    } else {
        "bash"
    }
}

/// Decide un permiso que pide el motor. Un agente que edita lo aprueba todo; uno de solo lectura
/// solo deja pasar lo que lee, busca o piensa. Manda el tipo de herramienta de ACP (kind) y, si el
/// motor no lo envia, el titulo. Las herramientas de jarvis ademas se filtran en el servidor MCP.
fn allows(readonly: bool, title: &str, kind: &str) -> bool {
    if !readonly {
        return true;
    }
    if matches!(kind, "edit" | "delete" | "move" | "execute" | "switch_mode") {
        return false;
    }
    let title = title.to_lowercase();
    let denied = [
        "write", "edit", "bash", "exec", "shell", "command", "delete", "remove", "codemode",
        "patch", "create", "rename", "move", "kill", "install",
    ];
    if denied.iter().any(|k| title.contains(k)) {
        return false;
    }
    if matches!(kind, "read" | "search" | "fetch" | "think") {
        return true;
    }
    let safe = [
        "read", "list", "glob", "grep", "fetch", "todo", "search", "load", "team_", "think",
        "message", "skill", "memory", "find", "view", "query", "docs", "resolve", "get", "lookup",
    ];
    safe.iter().any(|k| title.contains(k))
}

struct Sub {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    next: u64,
    sid: String,
    readonly: bool,
    text: String,
    /// Lo ultimo que dijo antes de su ultima herramienta: respaldo si termina sin texto final.
    narration: String,
    tools: u32,
    label: String,
    stop_reason: String,
    stderr: Arc<Mutex<VecDeque<String>>>,
    // Si devuelve true, la peticion en curso se abandona (parar, cancelar o cierre de Real).
    stop: Option<Box<dyn Fn() -> bool>>,
    checked: Instant,
}

impl Drop for Sub {
    fn drop(&mut self) {
        crate::team::kill_tree(self.child.id());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Sub {
    fn send(&mut self, v: &Value) -> Result<(), String> {
        writeln!(self.stdin, "{v}").map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())
    }

    /// Avisa al motor de que deje el turno: las herramientas en marcha se cortan antes de matar el proceso.
    fn cancel(&mut self) {
        if self.sid.is_empty() {
            return;
        }
        let sid = self.sid.clone();
        let _ = self.send(
            &json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": sid } }),
        );
    }

    fn stderr_tail(&self) -> String {
        let g = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let t = g.iter().cloned().collect::<Vec<String>>().join(" | ");
        if t.is_empty() {
            String::new()
        } else {
            format!(" (stderr: {})", t.chars().take(600).collect::<String>())
        }
    }

    fn should_stop(&mut self) -> bool {
        // Se mira como mucho cinco veces por segundo, tambien mientras el agente no para de hablar.
        if self.checked.elapsed() < Duration::from_millis(200) {
            return false;
        }
        self.checked = Instant::now();
        self.stop.as_ref().is_some_and(|f| f())
    }

    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .map_err(|e| {
                format!(
                    "{} cerro la conexion: {e}{}",
                    crate::ext::backend_name(),
                    self.stderr_tail()
                )
            })?;
        loop {
            if self.should_stop() {
                self.cancel();
                return Err(STOPPED.to_string());
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                self.cancel();
                return Err(TIMED_OUT.to_string());
            };
            let msg = match self.rx.recv_timeout(left.min(Duration::from_millis(250))) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => {
                    // El hilo lector termino: se deja un instante para que llegue el stderr.
                    thread::sleep(Duration::from_millis(150));
                    return Err(format!(
                        "{} cerro la conexion{}",
                        crate::ext::backend_name(),
                        self.stderr_tail()
                    ));
                }
            };
            if let Some(m) = msg["method"].as_str() {
                let m = m.to_string();
                if msg.get("id").is_some_and(|v| !v.is_null()) {
                    self.answer(&msg, &m)?;
                } else {
                    self.update(&msg, &m);
                }
            } else if msg["id"].as_u64() == Some(id) {
                if let Some(e) = msg.get("error").filter(|e| !e.is_null()) {
                    return Err(e.to_string());
                }
                return Ok(msg["result"].clone());
            }
        }
    }

    /// Un turno completo. Guarda el motivo por el que el motor lo dio por terminado.
    fn prompt(&mut self, text: &str, deadline: Instant) -> Result<(), String> {
        let sid = self.sid.clone();
        let r = self.request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }] }),
            deadline,
        )?;
        self.stop_reason = r["stopReason"].as_str().unwrap_or("").to_string();
        Ok(())
    }

    fn say(&self, line: &str) {
        live(&self.label, line);
        chat_line(&self.label, line);
    }

    fn update(&mut self, msg: &Value, m: &str) {
        if m != "session/update" {
            return;
        }
        let u = &msg["params"]["update"];
        match u["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if crate::refusal::terminal(u).is_some() {
                    // El texto de Kiro habla de /model, /rewind y /chat new, que aqui no existen.
                    self.text = crate::refusal::strip_notice(&self.text).0;
                    self.text.push_str("[Real] El filtro de seguridad del modelo rechaz\u{f3} esta tarea y Kiro no ten\u{ed}a modelo de respaldo. Reint\u{e9}ntala con otro modelo (par\u{e1}metro model) o reform\u{fa}lala.");
                } else if let Some(t) = u["content"]["text"].as_str() {
                    self.text.push_str(t);
                }
            }
            Some("session_info_update") => {
                // Rechazo con respaldo: el aviso de Kiro llega como texto y se pegaba a la
                // respuesta final que recibe el orquestador.
                if let Some(fb) = crate::refusal::fallback(u) {
                    if fb.refusal {
                        self.text = crate::refusal::strip_notice(&self.text).0;
                    }
                    let line = crate::refusal::fallback_line(&fb, &fb.from, fb.to.as_deref(), None);
                    self.say(&line);
                }
            }
            Some("tool_call") => {
                // lo que dijo antes de usar una herramienta es narracion; la respuesta final viene despues de la ultima
                self.tools += 1;
                let said = self.text.trim().to_string();
                if !said.is_empty() {
                    let short: String = said.chars().take(160).collect::<String>();
                    live(&self.label, &format!("dice: {short}"));
                    chat_line(&self.label, &format!("dice: {said}"));
                    self.narration = said;
                }
                let title = u["title"].as_str().unwrap_or("herramienta");
                self.say(&format!("\u{25b8} {title}"));
                for l in crate::view::summary(title, &u["rawInput"]) {
                    self.say(&l);
                }
                self.text.clear();
                if self.tools % 5 == 1 {
                    let n = self.tools;
                    update_meta(&self.label, |m| m["tools"] = json!(n));
                }
            }
            Some("tool_call_update") => {
                if matches!(u["status"].as_str(), Some("completed") | Some("failed")) {
                    for l in crate::view::output(u).into_iter().take(4) {
                        self.say(&l);
                    }
                    if u["status"].as_str() == Some("failed") {
                        self.say("\u{2717} fallo");
                    }
                }
            }
            _ => {}
        }
    }

    fn answer(&mut self, msg: &Value, m: &str) -> Result<(), String> {
        let id = msg["id"].clone();
        let res: Result<Value, String> = match m {
            "session/request_permission" => {
                Ok(json!({ "outcome": self.permission(&msg["params"]) }))
            }
            "_kiro/terminal/shell_type" => Ok(json!({ "shellType": shell_type() })),
            other => Err(format!("metodo no soportado: {other}")),
        };
        match res {
            Ok(r) => self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": r })),
            Err(e) => self.send(
                &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": e } }),
            ),
        }
    }

    fn permission(&mut self, p: &Value) -> Value {
        let title = p["toolCall"]["title"].as_str().unwrap_or("");
        let kind = p["toolCall"]["kind"].as_str().unwrap_or("");
        let opts = p["options"].as_array().cloned().unwrap_or_default();
        let find = |k: &str| -> Option<String> {
            opts.iter()
                .find(|o| o["kind"].as_str() == Some(k))
                .and_then(|o| o["optionId"].as_str())
                .map(String::from)
        };
        let ok = allows(self.readonly, title, kind);
        let pick = if ok {
            find("allow_once").or_else(|| find("allow_always"))
        } else {
            self.say(&format!(
                "\u{2717} permiso denegado (solo lectura): {title}"
            ));
            find("reject_once").or_else(|| find("reject_always"))
        };
        match pick {
            Some(o) => json!({ "outcome": "selected", "optionId": o }),
            None => json!({ "outcome": "cancelled" }),
        }
    }
}

/// Arranca el agente ACP del motor elegido y los hilos que leen sus mensajes y su stderr.
fn connect(label: String, readonly: bool) -> Result<Sub, String> {
    let mut child = spawn_agent()?;
    let pid = child.id();
    update_meta(&label, |m| m["pid"] = json!(pid));
    let name = crate::ext::backend_name();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("{name} no abrio stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{name} no abrio stdout"))?;
    let (tx, rx) = mpsc::channel::<Value>();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(l) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(l.trim()) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    // Las ultimas lineas de stderr explican por que el motor se cayo (sin sesion, sin Node, etc.).
    let stderr = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(err) = child.stderr.take() {
        let keep = stderr.clone();
        thread::spawn(move || {
            for line in BufReader::new(err).lines() {
                let Ok(l) = line else { break };
                let l = l.trim().to_string();
                if l.is_empty() {
                    continue;
                }
                let mut g = keep.lock().unwrap_or_else(|e| e.into_inner());
                if g.len() >= 8 {
                    g.pop_front();
                }
                g.push_back(l.chars().take(300).collect());
            }
        });
    }
    Ok(Sub {
        child,
        stdin,
        rx,
        next: 1,
        sid: String::new(),
        readonly,
        text: String::new(),
        narration: String::new(),
        tools: 0,
        label,
        stop_reason: String::new(),
        stderr,
        stop: None,
        checked: Instant::now(),
    })
}

/// Id de la opcion de configuracion de una categoria ("model", "thought_level") segun la anuncia el motor.
fn option_id(opts: &Value, category: &str, fallback: &str) -> String {
    opts.as_array()
        .and_then(|a| {
            a.iter().find(|o| {
                o["category"].as_str() == Some(category) || o["id"].as_str() == Some(fallback)
            })
        })
        .and_then(|o| o["id"].as_str())
        .unwrap_or(fallback)
        .to_string()
}

/// initialize, session/new con el servidor jarvis (con extra en su entorno) y los servidores MCP
/// del usuario, modo, modelo y pensamiento. Devuelve el sessionId.
fn open_session(
    sub: &mut Sub,
    model: Option<&str>,
    effort: Option<&str>,
    extra: &[(String, String)],
    deadline: Instant,
) -> Result<String, String> {
    let cwd = env::current_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let mut envs = vec![json!({ "name": "JARVIS_SUBAGENT", "value": "1" })];
    envs.push(json!({ "name": "JARVIS_SUB_ID", "value": sub.label.clone() }));
    envs.push(json!({ "name": "JARVIS_LEAD_KEY", "value": session_key() }));
    if let Ok(k) = env::var("JARVIS_ORCH_KEY") {
        if crate::team::enabled(&k) {
            envs.push(json!({ "name": "JARVIS_TEAM", "value": k }));
        }
    }
    if sub.readonly {
        envs.push(json!({ "name": "JARVIS_READONLY", "value": "1" }));
    }
    for (k, v) in extra {
        envs.push(json!({ "name": k, "value": v }));
    }
    let init = sub.request(
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "jarvis-code-subagent", "version": env!("CARGO_PKG_VERSION") }
        }),
        deadline,
    )?;
    envs.push(json!({ "name": "REAL_BACKEND", "value": crate::ext::backend() }));
    let mut servers = vec![
        json!({ "name": "jarvis", "command": exe.display().to_string(), "args": ["--mcp", cwd.clone()], "env": envs }),
    ];
    // Los mismos servidores MCP que ve el agente principal (documentacion, busqueda web...).
    // JARVIS_SUB_MCP=0 los deja solo con jarvis.
    if env::var("JARVIS_SUB_MCP").map_or(true, |v| v.trim() != "0") {
        servers.extend(crate::ext::user_servers());
    }
    let params = json!({ "cwd": cwd, "mcpServers": servers });
    let res = match sub.request("session/new", params.clone(), deadline) {
        Err(e) if e.contains("-32000") => {
            let id = crate::ext::auth_method(&init["authMethods"]).ok_or(e)?;
            sub.request("authenticate", json!({ "methodId": id }), deadline)?;
            sub.request("session/new", params, deadline)?
        }
        r => r?,
    };
    let sid = res["sessionId"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "session/new no devolvio sessionId".to_string())?;
    sub.sid = sid.clone();
    let mut opts = res["configOptions"].clone();
    if let Some(md) = crate::ext::agent_mode() {
        if let Ok(r) = sub.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": "mode", "value": md }),
            deadline,
        ) {
            if r["configOptions"].is_array() {
                opts = r["configOptions"].clone();
            }
        }
        // Kiro tarda un momento en conectar el servidor jarvis tras cambiar de modo; sin esta
        // espera el primer mensaje no ve sus herramientas.
        thread::sleep(Duration::from_millis(2000));
    }
    if let Some(m) = model {
        let cfg = option_id(&opts, "model", "model");
        let first = sub.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": cfg, "value": m }),
            deadline,
        );
        let set = match first {
            Ok(_) => Ok(()),
            Err(e) if e == STOPPED || e == TIMED_OUT => return Err(e),
            // Los motores sin opciones de configuracion cambian de modelo con session/set_model.
            Err(_) => sub
                .request(
                    "session/set_model",
                    json!({ "sessionId": sid, "modelId": m }),
                    deadline,
                )
                .map(|_| ()),
        };
        if let Err(e) = set {
            if e == STOPPED || e == TIMED_OUT {
                return Err(e);
            }
            let why: String = e.chars().take(160).collect();
            sub.say(&format!(
                "\u{21b3} el motor no acepto el modelo {m}; sigue con el suyo por defecto ({why})"
            ));
        }
    }
    if let Some(e) = effort {
        let cfg = option_id(&opts, "thought_level", crate::ext::effort_id());
        match sub.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": cfg, "value": e }),
            deadline,
        ) {
            Err(x) if x == STOPPED || x == TIMED_OUT => return Err(x),
            Err(_) => sub.say(&format!(
                "\u{21b3} el motor no acepto el nivel de pensamiento {e}; sigue con el suyo"
            )),
            Ok(_) => {}
        }
    }
    Ok(sid)
}

// ----- lanzar y conducir un subagente -----

#[derive(Clone)]
struct Spec {
    kind: String,
    role: &'static str,
    readonly: bool,
    prompt: String,
    secs: u64,
    model: Option<String>,
    effort: Option<String>,
    /// Nombre de rol visible ("backend", "tests"): sustituye al id en el panel y sirve para escribirle.
    name: String,
    /// Rutas que este agente puede escribir. Vacio = sin restriccion.
    scope: Vec<String>,
}

/// Un nombre de rol corto y seguro: letras, numeros, guion y guion bajo.
fn clean_name(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else if c == ' ' {
                '-'
            } else {
                '-'
            }
        })
        .take(24)
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn known_agents() -> String {
    let mut names: Vec<String> = catalog().iter().map(|(n, _)| n.to_string()).collect();
    for n in crate::ext::agent_names() {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names.join(", ")
}

/// Lee una tarea de la llamada. `base` da los valores comunes de un lote (tasks).
fn spec_from(a: &Value, base: &Value) -> Result<Spec, String> {
    let get = |k: &str| a[k].as_str().or_else(|| base[k].as_str());
    let kind = get("agent").unwrap_or("general").trim().to_string();
    let (role, readonly) = profile(&kind).ok_or_else(|| {
        format!(
            "agente desconocido: {kind} (disponibles: {})",
            known_agents()
        )
    })?;
    let prompt = a["prompt"]
        .as_str()
        .or_else(|| a["task"].as_str())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "falta 'prompt': la tarea completa del subagente".to_string())?;
    let secs = a["timeout"]
        .as_u64()
        .or_else(|| base["timeout"].as_u64())
        .unwrap_or_else(default_timeout)
        .clamp(10, 3600);
    // Modelo y pensamiento: lo que pide la llamada > config del agente > por defecto global.
    let (model, effort) = resolve(
        &kind,
        get("model"),
        get("effort").or_else(|| get("thinking")),
    );
    let name = get("name").map(clean_name).unwrap_or_default();
    let scope: Vec<String> = a["scope"]
        .as_array()
        .or_else(|| base["scope"].as_array())
        .map(|v| {
            v.iter()
                .filter_map(|x| x.as_str())
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(Spec {
        kind,
        role,
        readonly,
        prompt: prompt.to_string(),
        secs,
        model,
        effort,
        name,
        scope,
    })
}

fn check_capacity(extra: usize) -> Result<(), String> {
    let running = running_count();
    let max = max_parallel();
    if running + extra > max {
        return Err(format!(
            "no caben {extra} subagente(s) mas: hay {running} trabajando y el limite es {max} a la vez (JARVIS_SUB_MAX). Espera a que terminen con subagent {{\"action\":\"wait\"}}, para alguno con {{\"action\":\"stop\",\"id\":\"...\"}} o lanza el lote sin background: asi hace cola solo"
        ));
    }
    Ok(())
}

/// Registra el agente y deja su tarea completa al principio de su chat: es lo que el usuario lee
/// para seguir el trabajo.
fn enroll(spec: &Spec, background: bool) -> String {
    let id = new_id(&spec.kind);
    register(&id, spec, background);
    let who = if spec.name.is_empty() {
        spec.kind.clone()
    } else {
        format!("{}, nombre {}", spec.kind, spec.name)
    };
    let scope = if spec.scope.is_empty() {
        String::new()
    } else {
        format!(", escribe solo en {}", spec.scope.join(", "))
    };
    chat_line(
        &id,
        &format!(
            "tarea del orquestador (agente {who}, modelo {}, pensamiento {}{scope}):\n{}\n[fin de la tarea]",
            spec.model.as_deref().unwrap_or("por defecto"),
            spec.effort.as_deref().unwrap_or("por defecto"),
            spec.prompt
        ),
    );
    id
}

fn footer(id: &str, sub: &Sub, started: Instant) -> String {
    let mut f = format!(
        "[subagente {id}: {} llamadas a herramientas \u{b7} {}s",
        sub.tools,
        started.elapsed().as_secs()
    );
    match sub.stop_reason.as_str() {
        "" | "end_turn" => {}
        "max_tokens" => {
            f.push_str(" \u{b7} cortado por limite de tokens: el informe puede estar incompleto")
        }
        "max_turn_requests" => {
            f.push_str(" \u{b7} cortado por limite de pasos del motor: puede faltar trabajo")
        }
        "refusal" => f.push_str(" \u{b7} el modelo rechazo la tarea"),
        other => f.push_str(&format!(" \u{b7} fin de turno: {other}")),
    }
    f.push(']');
    f
}

/// Abre la sesion; si el motor se cae al arrancar (antes de hacer nada), lo intenta una vez mas.
fn open_with_retry(spec: &Spec, id: &str, deadline: Instant) -> Result<Sub, String> {
    let mut last = String::new();
    for attempt in 0..2 {
        if stop_requested(id) {
            return Err(STOPPED.to_string());
        }
        if attempt > 0 {
            let why: String = last.chars().take(200).collect();
            live(
                id,
                &format!("\u{21b3} el motor no arranco ({why}); reintento"),
            );
            chat_line(
                id,
                &format!("\u{21b3} el motor no arranco ({last}); reintento"),
            );
            thread::sleep(Duration::from_millis(1500));
        }
        // Sin ejecutable no hay nada que reintentar.
        let mut sub = connect(id.to_string(), spec.readonly)?;
        let stop_id = id.to_string();
        let lead: u32 = session_key().parse().unwrap_or(0);
        let me = std::process::id();
        sub.stop = Some(Box::new(move || {
            stop_requested(&stop_id) || (lead != 0 && lead != me && !crate::team::alive(lead))
        }));
        let mut extra: Vec<(String, String)> = Vec::new();
        if !spec.name.is_empty() {
            extra.push(("JARVIS_NAME".to_string(), spec.name.clone()));
        }
        if !spec.scope.is_empty() {
            extra.push(("JARVIS_SCOPE".to_string(), spec.scope.join(";")));
        }
        match open_session(
            &mut sub,
            spec.model.as_deref(),
            spec.effort.as_deref(),
            &extra,
            deadline,
        ) {
            Ok(_) => return Ok(sub),
            Err(e) if e == STOPPED || e == TIMED_OUT => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Primer turno: la tarea, los hooks SubagentStop y, si termina sin informe, se le pide uno.
fn first_turn(sub: &mut Sub, spec: &Spec, deadline: Instant) -> Result<String, String> {
    // Reglas de equipo: van antes de la tarea, que empieza siempre por el encargo del orquestador.
    let mut team = String::new();
    if !spec.name.is_empty() {
        team.push_str(&format!(" Your name in the team is \"{}\".", spec.name));
    }
    if !spec.scope.is_empty() {
        team.push_str(&format!(
            " You may only write: {}. write and edit outside that list are refused by the tool: instead of insisting, ask \"lider\" to reassign the work or message the owner of that file.",
            spec.scope.join(", ")
        ));
    }
    team.push_str(" If another agent already holds a file you need, message it (or lider) instead of overwriting it, and never use bash redirection to write files that are not yours. When the user gives a new instruction, lider forwards it to you: apply it to your part without redoing what is already finished.");
    let text = format!(
        "{COMMON}{}{}{}{}\n\nTask:\n{}",
        spec.role,
        crate::style::VOICE,
        crate::style::AUTHORSHIP,
        team,
        spec.prompt
    );
    sub.prompt(&text, deadline)?;
    let mut again = 0;
    while again < 2 {
        let Some(why) = crate::ext::subagent_stop(&spec.kind, &sub.text, again > 0) else {
            break;
        };
        again += 1;
        sub.prompt(&format!("[SubagentStop hook] {why}"), deadline)?;
    }
    if sub.text.trim().is_empty() && sub.stop_reason != "refusal" {
        // Termino con una herramienta y sin decir nada: el padre solo recibe el texto final.
        sub.say("\u{21b3} termino sin informe; se le pide");
        let asked = sub.prompt(
            "You ended your turn without a final report. Write it now as plain text, without calling any tool: what you found or changed, with file paths and line numbers, and what is left.",
            deadline,
        );
        if let Err(e) = asked {
            if sub.narration.is_empty() {
                return Err(e);
            }
        }
    }
    let said = sub.text.trim().to_string();
    Ok(if !said.is_empty() {
        said
    } else if !sub.narration.is_empty() {
        format!(
            "(el subagente no escribio un informe final; lo ultimo que dijo fue:)\n{}",
            sub.narration
        )
    } else {
        "(el subagente no devolvio texto)".to_string()
    })
}

fn failure(id: &str, e: &str, partial: &str) -> String {
    let partial = partial.trim();
    let head = if e == STOPPED {
        format!("subagente {id} detenido antes de terminar")
    } else if e == TIMED_OUT {
        format!("subagente {id} agoto su tiempo (sube 'timeout' o divide la tarea)")
    } else {
        format!("subagente {id} fallo: {e}")
    };
    if partial.is_empty() {
        head
    } else {
        format!("{head}\nparcial: {partial}")
    }
}

/// Conduce un subagente de principio a fin. En primer plano devuelve el informe y cierra la
/// sesion; en segundo plano publica el informe y sigue atendiendo su buzon con el mismo contexto.
fn execute(spec: &Spec, id: &str, background: bool) -> Result<String, String> {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(spec.secs);
    live(
        id,
        &format!(
            "inicia: {}",
            spec.prompt
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect::<String>()
        ),
    );
    let mut sub = match open_with_retry(spec, id, deadline) {
        Ok(s) => s,
        Err(e) => {
            live(id, &format!("\u{2717} no arranco: {e}"));
            chat_line(id, &format!("\u{2717} no arranco: {e}"));
            return Err(failure(id, &e, ""));
        }
    };
    let first = match first_turn(&mut sub, spec, deadline) {
        Ok(t) => {
            live(id, &format!("\u{2713} listo ({} herramientas)", sub.tools));
            chat_line(id, &format!("respuesta: {t}"));
            t
        }
        Err(e) => {
            live(id, &format!("\u{2717} fallo: {e}"));
            chat_line(id, &format!("\u{2717} fallo: {e}"));
            let partial = if sub.text.trim().is_empty() {
                sub.narration.clone()
            } else {
                sub.text.clone()
            };
            return Err(failure(id, &e, &partial));
        }
    };
    let tools = sub.tools;
    update_meta(id, |m| m["tools"] = json!(tools));
    let mut total = format!("{first}\n\n{}", footer(id, &sub, started));
    if !background {
        return Ok(total);
    }
    // El subagente en segundo plano no muere al terminar: publica su resultado y sigue atendiendo
    // su buzon en la misma sesion, asi el lider puede pedirle ajustes sin perder el contexto.
    write_result(id, &total);
    set_status(id, "esperando");
    notify(id);
    let mut turns = 1usize;
    let mut last = Instant::now();
    loop {
        if stop_requested(id) || sub.stop.as_ref().is_some_and(|f| f()) {
            live(id, "sesion cerrada");
            break;
        }
        if turns >= max_turns() || last.elapsed() >= Duration::from_secs(idle_secs()) {
            live(id, "sesion cerrada (sin mensajes)");
            break;
        }
        thread::sleep(Duration::from_millis(400));
        let msgs = take_messages(id);
        if msgs.is_empty() {
            continue;
        }
        let body = msgs
            .iter()
            .map(|(from, text)| format!("From {from}:\n{text}"))
            .collect::<Vec<String>>()
            .join("\n\n");
        chat_line(id, &format!("[mensajes recibidos]\n{body}"));
        live(id, "mensaje recibido, respondiendo");
        set_status(id, "corriendo");
        sub.text.clear();
        sub.narration.clear();
        let text = format!(
            "[Mensajes de otros agentes]\n{body}\n\nResponde a lo que piden y sigue con tu tarea. Sin saludos ni agradecimientos."
        );
        let turn_started = Instant::now();
        let r = sub.prompt(&text, turn_started + Duration::from_secs(spec.secs));
        match r {
            Ok(()) => {
                let said = sub.text.trim().to_string();
                let said = if !said.is_empty() {
                    said
                } else if !sub.narration.is_empty() {
                    sub.narration.clone()
                } else {
                    "(sin texto)".to_string()
                };
                chat_line(id, &format!("respuesta: {said}"));
                total.push_str(&format!("\n\n[respuesta al mensaje {turns}]\n{said}"));
                write_result(id, &total);
                let tools = sub.tools;
                update_meta(id, |m| m["tools"] = json!(tools));
                set_status(id, "esperando");
                notify(id);
                live(
                    id,
                    &format!("\u{2713} turno {} terminado, esperando mensajes", turns + 1),
                );
                turns += 1;
                last = Instant::now();
            }
            Err(e) if e == STOPPED => break,
            Err(e) => {
                let why = format!("fallo al responder a un mensaje: {e}");
                live(id, &format!("\u{2717} {why}"));
                chat_line(id, &format!("\u{2717} {why}"));
                total.push_str(&format!("\n\n{why}"));
                return Err(total);
            }
        }
    }
    Ok(total)
}

/// Lanza un subagente de segundo plano como proceso propio (`real --subagent-run <id>`): sigue
/// vivo aunque el motor reinicie el servidor MCP o termine el script de codemode que lo lanzo.
fn launch_background(spec: &Spec) -> Result<String, String> {
    let id = enroll(spec, true);
    let saved = write_atomic(
        &file(&id, "spec.json"),
        &json!({
            "kind": spec.kind,
            "prompt": spec.prompt,
            "secs": spec.secs,
            "model": spec.model,
            "effort": spec.effort,
            "name": spec.name,
            "scope": spec.scope,
        })
        .to_string(),
    );
    let spawned = saved.map_err(|e| e.to_string()).and_then(|()| {
        crate::team::spawn_detached(
            &["--subagent-run", &id],
            &[("JARVIS_ORCH_KEY".to_string(), session_key())],
        )
    });
    match spawned {
        Ok(pid) => {
            update_meta(&id, |m| {
                if m["runner"].is_null() {
                    m["runner"] = json!(pid);
                    m["owner"] = json!(pid);
                }
            });
            Ok(id)
        }
        Err(e) => {
            let why = format!("no pude lanzar el proceso del subagente: {e}");
            chat_line(&id, &format!("\u{2717} {why}"));
            finish(&id, false, &why);
            Err(format!("subagente {id}: {why}"))
        }
    }
}

/// `real --subagent-run <id>`: el proceso que conduce a un subagente de segundo plano.
pub fn cli_entry() -> Option<ExitCode> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("--subagent-run") {
        return None;
    }
    let Some(id) = args.get(1).filter(|i| valid_id(i)) else {
        return Some(ExitCode::FAILURE);
    };
    Some(run_detached(id))
}

fn run_detached(id: &str) -> ExitCode {
    let me = std::process::id();
    update_meta(id, |m| {
        m["runner"] = json!(me);
        m["owner"] = json!(me);
    });
    let spec = fs::read_to_string(file(id, "spec.json"))
        .map_err(|e| format!("no pude leer la tarea: {e}"))
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
        .and_then(|v| {
            let kind = v["kind"].as_str().unwrap_or("general").to_string();
            let (role, readonly) =
                profile(&kind).ok_or_else(|| format!("agente desconocido: {kind}"))?;
            Ok(Spec {
                kind,
                role,
                readonly,
                prompt: v["prompt"].as_str().unwrap_or("").to_string(),
                secs: v["secs"].as_u64().unwrap_or_else(default_timeout),
                model: v["model"].as_str().map(String::from),
                effort: v["effort"].as_str().map(String::from),
                name: v["name"].as_str().unwrap_or("").to_string(),
                scope: v["scope"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str())
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        });
    let res = spec.and_then(|s| execute(&s, id, true));
    match res {
        Ok(t) => {
            finish(id, true, &t);
            ExitCode::SUCCESS
        }
        Err(e) => {
            let stopped = stop_requested(id);
            finish(id, false, &e);
            if !stopped {
                notify(id);
            }
            ExitCode::FAILURE
        }
    }
}

// ----- cancelacion: que peticion del motor espera a que agentes -----

thread_local! {
    static REQUEST: RefCell<Option<String>> = const { RefCell::new(None) };
}
static CALLS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static CANCELLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// El servidor MCP marca el hilo con el id de la peticion tools/call que esta atendiendo.
pub fn bind_request(key: Option<String>) {
    REQUEST.with(|r| *r.borrow_mut() = key);
}

fn current_request() -> Option<String> {
    REQUEST.with(|r| r.borrow().clone())
}

fn track(req: &Option<String>, id: &str) {
    if let Some(k) = req {
        let mut g = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        g.push((k.clone(), id.to_string()));
    }
}

/// El motor cancelo esa peticion (el usuario pulso Esc): los agentes que esperaba se paran.
pub fn cancel_request(key: &str) {
    {
        let mut c = CANCELLED.lock().unwrap_or_else(|e| e.into_inner());
        if !c.iter().any(|k| k == key) {
            c.push(key.to_string());
        }
    }
    let ids: Vec<String> = CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, id)| id.clone())
        .collect();
    for id in ids {
        let _ = fs::write(file(&id, "stop"), "1");
    }
}

/// Esc del usuario: para todos los agentes que este proceso tiene en marcha, aunque el motor no
/// haya podido avisar de la cancelacion de su peticion (un script o un comando ocupaba el turno).
pub fn cancel_all_running() {
    let ids: Vec<String> = CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, id)| id.clone())
        .collect();
    for id in ids {
        let _ = fs::write(file(&id, "stop"), "1");
    }
}

pub fn end_request(key: &str) {
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(k, _)| k != key);
    CANCELLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|k| k != key);
}

/// Ultima instruccion difundida a los subagentes, para no repetir el mismo aviso dos veces.
static LAST_BCAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// La peticion que atiende este hilo fue cancelada: las esperas largas (wait, cadenas) lo consultan.
pub fn request_cancelled() -> bool {
    current_request().is_some_and(|k| {
        CANCELLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&k)
    })
}

// ----- la herramienta subagent -----

/// Dentro de un script de codemode no se puede esperar a un subagente: el script bloquea el turno
/// entero y el usuario se queda sin poder hablar con el agente. Ahi toda tarea se lanza en segundo
/// plano y devuelve su id al momento; el informe llega solo cuando termina.
fn en_segundo_plano(a: &Value) -> Value {
    // En un script de codemode y en modo orquestador el turno nunca espera a un subagente: se
    // lanza, se devuelve el id y el informe llega solo cuando termina.
    let forzar = env::var_os("JARVIS_IN_CODEMODE").is_some() || crate::mcp::orch_active();
    en_segundo_plano_si(a, forzar)
}

fn en_segundo_plano_si(a: &Value, en_codemode: bool) -> Value {
    if !en_codemode {
        return a.clone();
    }
    // Consultas (list, wait, collect, stop, message): se dejan tal cual.
    if a["action"].is_string() {
        return a.clone();
    }
    // Si no es una tarea, tampoco se toca.
    if a["tasks"].is_null() && a["prompt"].is_null() {
        return a.clone();
    }
    // Una espera explicita manda: el que la pide sabe que se queda esperando.
    if a["wait"].as_u64().is_some_and(|w| w > 0) || a["background"].as_bool() == Some(false) {
        return a.clone();
    }
    let mut v = a.clone();
    v["background"] = json!(true);
    v
}

pub fn run(a: &Value) -> Result<String, String> {
    if env::var("JARVIS_SUBAGENT").is_ok() {
        return Err("los subagentes no se pueden anidar".to_string());
    }
    let a = &en_segundo_plano(a);
    // Consultas sobre los subagentes: lista, esperar, recoger el resultado o parar.
    if let Some(act) = a["action"].as_str() {
        return match act {
            "list" | "status" => Ok(list_text()),
            "files" => Ok(crate::claims::board()),
            "collect" => collect(a),
            "wait" => wait(a),
            "stop" => stop(a),
            "message" => {
                let to = a["to"]
                    .as_str()
                    .or_else(|| a["id"].as_str())
                    .ok_or("falta 'to'")?;
                let text = a["text"].as_str().ok_or("falta 'text'")?;
                let from = env::var("JARVIS_SUB_ID")
                    .or_else(|_| env::var("JARVIS_TEAM_MEMBER"))
                    .unwrap_or_else(|_| "lider".to_string());
                send_message(to, &from, text)
            }
            o => Err(format!(
                "accion desconocida: {o} (usa list, files, wait, collect, stop o message)"
            )),
        };
    }
    if !a["tasks"].is_null() {
        return run_batch(a);
    }
    let spec = spec_from(a, &Value::Null)?;
    check_capacity(1)?;
    if a["background"].as_bool() == Some(true) {
        let id = launch_background(&spec)?;
        let who = if spec.name.is_empty() {
            format!("subagente {id}")
        } else {
            format!("subagente {} ({id})", spec.name)
        };
        let scope = if spec.scope.is_empty() {
            String::new()
        } else {
            format!(" Escribe solo en: {}.", spec.scope.join(", "))
        };
        return Ok(format!(
            "{who} lanzado en segundo plano (modelo {}, pensamiento {}).{scope} Tiene su propio chat y contexto: sigue con tu trabajo y su resultado te llega solo cuando termine. Para esperarlo ahora: subagent {{\"action\":\"wait\",\"ids\":[\"{id}\"]}}; para escribirle: message {{\"to\":\"{id}\",\"text\":\"...\"}}.",
            spec.model.as_deref().unwrap_or("por defecto"),
            spec.effort.as_deref().unwrap_or("por defecto")
        ));
    }
    let id = enroll(&spec, false);
    track(&current_request(), &id);
    let res = execute(&spec, &id, false);
    match &res {
        Ok(t) => finish(&id, true, t),
        Err(e) => finish(&id, false, e),
    }
    res
}

/// Varias tareas a la vez: `tasks` es una lista de {agent, prompt, model, effort, timeout}. Cada
/// una es un subagente con su propio contexto; corren en paralelo y la respuesta trae todos los
/// informes en el orden pedido. Con background:true se lanzan todas y se devuelven los ids.
fn run_batch(a: &Value) -> Result<String, String> {
    let list = a["tasks"]
        .as_array()
        .ok_or("'tasks' debe ser una lista de {agent, prompt}")?;
    if list.is_empty() {
        return Err("'tasks' esta vacia".to_string());
    }
    if list.len() > MAX_TASKS {
        return Err(format!(
            "'tasks' trae {} tareas y el maximo por llamada es {MAX_TASKS}",
            list.len()
        ));
    }
    // Se validan todas antes de lanzar ninguna: un lote a medias es peor que un error claro.
    let mut specs = Vec::new();
    for (i, t) in list.iter().enumerate() {
        let item = if t.is_string() {
            json!({ "prompt": t })
        } else {
            t.clone()
        };
        specs.push(spec_from(&item, a).map_err(|e| format!("tarea {}: {e}", i + 1))?);
    }
    let total = specs.len();
    if a["background"].as_bool() == Some(true) {
        check_capacity(total)?;
        let mut lines = Vec::new();
        for s in &specs {
            match launch_background(s) {
                Ok(id) => lines.push(format!("{id}  ({})", s.kind)),
                Err(e) => lines.push(format!("no lanzado: {e}")),
            }
        }
        return Ok(format!(
            "{total} subagentes lanzados en segundo plano:\n{}\nSus resultados te llegan solos; para esperarlos a todos ahora: subagent {{\"action\":\"wait\"}}.",
            lines.join("\n")
        ));
    }
    check_capacity(1)?;
    let free = max_parallel().saturating_sub(running_count()).max(1);
    let workers = total.min(free);
    let ids: Vec<String> = specs.iter().map(|s| enroll(s, false)).collect();
    let req = current_request();
    for id in &ids {
        // Hasta que le toque turno figura en cola, no trabajando.
        set_status(id, "en cola");
        track(&req, id);
    }
    let next = AtomicUsize::new(0);
    type Done = Option<(Result<String, String>, u64)>;
    let results: Mutex<Vec<Done>> = Mutex::new(vec![None; total]);
    let batch_started = Instant::now();
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                bind_request(req.clone());
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= total {
                        break;
                    }
                    let (spec, id) = (&specs[i], &ids[i]);
                    let began = Instant::now();
                    let res = if stop_requested(id) || request_cancelled() {
                        Err(failure(id, STOPPED, ""))
                    } else {
                        set_status(id, "corriendo");
                        execute(spec, id, false)
                    };
                    match &res {
                        Ok(t) => finish(id, true, t),
                        Err(e) => finish(id, false, e),
                    }
                    let secs = began.elapsed().as_secs();
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some((res, secs));
                }
            });
        }
    });
    let results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut out = String::new();
    let mut ok = 0usize;
    for (i, r) in results.into_iter().enumerate() {
        let (res, secs) = r.unwrap_or((Err("no llego a ejecutarse".to_string()), 0));
        let state = if res.is_ok() { "listo" } else { "fallo" };
        if res.is_ok() {
            ok += 1;
        }
        let body = match res {
            Ok(t) | Err(t) => t,
        };
        let who = if specs[i].name.is_empty() {
            String::new()
        } else {
            format!("{}, ", specs[i].name)
        };
        out.push_str(&format!(
            "===== [{}/{total}] {who}{} ({}) \u{b7} {state} \u{b7} {secs}s =====\n{}\n\n",
            i + 1,
            ids[i],
            specs[i].kind,
            cap_report(&body, total)
        ));
    }
    let summary = format!(
        "{ok} de {total} subagentes terminaron bien en {}s ({workers} a la vez).",
        batch_started.elapsed().as_secs()
    );
    if ok == 0 {
        return Err(format!("{out}{summary}"));
    }
    Ok(format!("{out}{summary}"))
}

/// Reparte el tamano de la respuesta entre los informes de un lote; el completo queda en collect.
fn cap_report(text: &str, total: usize) -> String {
    let budget = (26_000 / total.max(1)).max(1_500);
    if text.len() <= budget {
        return text.to_string();
    }
    let mut end = budget;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[... informe recortado: {} de {} bytes; el completo con subagent {{\"action\":\"collect\",\"id\":\"...\"}}]",
        &text[..end],
        end,
        text.len()
    )
}

fn list_text() -> String {
    let all = metas();
    let mut subs: Vec<&(String, Value)> = all.iter().filter(|(_, m)| mine(m)).collect();
    if subs.is_empty() {
        return "sin subagentes".to_string();
    }
    subs.sort_by_key(|(_, m)| std::cmp::Reverse(m["started"].as_u64().unwrap_or(0)));
    let now = now_ms();
    subs.iter()
        .map(|(id, m)| {
            let started = m["started"].as_u64().unwrap_or(0);
            let end = m["ended"].as_u64().unwrap_or(now);
            let model = m["model"].as_str().unwrap_or("");
            let name = m["name"].as_str().unwrap_or("");
            format!(
                "{}{id}  {}  {}{}  modelo {}  {}s  {} herramientas  \u{2014} {}",
                if name.is_empty() {
                    String::new()
                } else {
                    format!("{name} ({id})  ")
                },
                m["status"].as_str().unwrap_or("?"),
                m["kind"].as_str().unwrap_or("?"),
                if m["background"].as_bool() == Some(true) {
                    " (segundo plano)"
                } else {
                    ""
                },
                if model.is_empty() {
                    "por defecto"
                } else {
                    model
                },
                end.saturating_sub(started) / 1000,
                m["tools"].as_u64().unwrap_or(0),
                m["task"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<String>>()
        .join("\n")
}

/// Estado y resultado de un agente tal como se le cuenta al orquestador. None si sigue trabajando.
fn outcome(id: &str, m: &Value) -> Option<Result<String, String>> {
    match m["status"].as_str() {
        Some("listo") => Some(Ok(format!("[{id} listo]\n{}", result_text(id)))),
        Some("esperando") => Some(Ok(format!(
            "[{id} termino su turno y sigue vivo esperando mensajes]\n{}",
            tail(&result_text(id), 8_000)
        ))),
        Some("fallo") => Some(Err(format!("[{id} fallo]\n{}", result_text(id)))),
        Some("detenido") => Some(Ok(format!("[{id} detenido]\n{}", result_text(id)))),
        _ => None,
    }
}

fn collect(a: &Value) -> Result<String, String> {
    let id = a["id"].as_str().ok_or("falta 'id'")?;
    if !valid_id(id) {
        return Err("id invalido".to_string());
    }
    // Dentro de un script de codemode no se espera: devuelve lo que haya en el momento.
    let dentro = env::var_os("JARVIS_IN_CODEMODE").is_some();
    let wait = a["wait"]
        .as_u64()
        .unwrap_or(if dentro { 0 } else { 60 })
        .clamp(0, 1800);
    let deadline = Instant::now() + Duration::from_secs(wait);
    loop {
        let Some(m) = meta(id) else {
            // Un id de una sesion anterior ya no vale (al arrancar se limpia el registro). Se
            // contesta con lo que hay en vez de romper el script que lo pidio.
            return Ok(format!(
                "no existe el subagente {id}: los de una sesion anterior ya no valen. Esto es lo que hay ahora:\n{}",
                list_text()
            ));
        };
        if let Some(r) = outcome(id, &m) {
            // Ya lo tiene el orquestador: no se le vuelve a entregar como aviso automatico.
            let _ = fs::remove_file(file(id, "notify"));
            return r;
        }
        if Instant::now() >= deadline || request_cancelled() {
            return Ok(format!(
                "[{id}] sigue corriendo; espera el aviso automatico o vuelve a pedir collect. Lo ultimo que hizo:\n{}",
                chat_tail(id, 12)
            ));
        }
        thread::sleep(Duration::from_millis(300));
    }
}

/// Espera a varios agentes de segundo plano a la vez (ids, o todos los que trabajan en esta
/// sesion) y devuelve todos sus informes juntos.
fn wait(a: &Value) -> Result<String, String> {
    let mut ids: Vec<String> = a["ids"]
        .as_array()
        .map(|v| {
            v.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if let Some(one) = a["id"].as_str() {
        ids.push(one.to_string());
    }
    if ids.is_empty() {
        ids = metas()
            .into_iter()
            .filter(|(id, m)| {
                mine(m)
                    && m["background"].as_bool() == Some(true)
                    && (m["status"].as_str() == Some("corriendo") || file(id, "notify").exists())
            })
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            return Ok(
                "no hay subagentes de segundo plano trabajando ni resultados pendientes"
                    .to_string(),
            );
        }
    }
    ids.sort();
    ids.dedup();
    // Si algun id ya no existe se avisa y se sigue con los demas: un id viejo no debe tumbar
    // toda la espera (antes el script de codemode fallaba entero por uno solo).
    let pedidos = ids.len();
    let mut fuera: Vec<String> = Vec::new();
    ids.retain(|id| {
        let ok = valid_id(id) && meta(id).is_some();
        if !ok {
            fuera.push(id.clone());
        }
        ok
    });
    if ids.is_empty() {
        return Ok(format!(
            "no existe ninguno de los subagentes pedidos ({}). Esto es lo que hay ahora:\n{}",
            fuera.join(", "),
            list_text()
        ));
    }
    let _ = pedidos;
    // En un script de codemode no se espera: se devuelve el estado y el informe llega solo.
    let dentro = env::var_os("JARVIS_IN_CODEMODE").is_some();
    let secs = a["wait"]
        .as_u64()
        .or_else(|| a["timeout"].as_u64())
        .unwrap_or(if dentro { 0 } else { 300 })
        .clamp(0, 1800);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let busy = |id: &String| meta(id).is_some_and(|m| outcome(id, &m).is_none());
    while ids.iter().any(busy) && Instant::now() < deadline && !request_cancelled() {
        thread::sleep(Duration::from_millis(300));
    }
    let total = ids.len();
    let mut out = String::new();
    let mut pending = 0usize;
    for id in &ids {
        let Some(m) = meta(id) else { continue };
        match outcome(id, &m) {
            Some(r) => {
                let _ = fs::remove_file(file(id, "notify"));
                let body = match r {
                    Ok(t) | Err(t) => t,
                };
                out.push_str(&format!("{}\n\n", cap_report(&body, total)));
            }
            None => {
                pending += 1;
                out.push_str(&format!(
                    "[{id} sigue corriendo] lo ultimo que hizo:\n{}\n\n",
                    chat_tail(id, 6)
                ));
            }
        }
    }
    out.push_str(&if pending == 0 {
        format!("{total} subagente(s) terminaron.")
    } else {
        format!(
            "{} de {total} terminaron; {pending} siguen trabajando: su resultado llega solo o vuelve a llamar a wait.",
            total - pending
        )
    });
    Ok(out)
}

fn stop(a: &Value) -> Result<String, String> {
    let targets: Vec<String> = match a["id"].as_str() {
        Some("todos") | Some("all") | Some("*") => list()
            .into_iter()
            .filter(|s| is_active(&s.status))
            .map(|s| s.id)
            .collect(),
        Some(id) => vec![id.to_string()],
        None => return Err("falta 'id' (o \"todos\")".to_string()),
    };
    if targets.is_empty() {
        return Ok("no hay subagentes activos".to_string());
    }
    let mut hechos: Vec<String> = Vec::new();
    for id in &targets {
        if !valid_id(id) || meta(id).is_none() {
            continue;
        }
        fs::write(file(id, "stop"), "1").map_err(|e| e.to_string())?;
        hechos.push(id.clone());
    }
    if hechos.is_empty() {
        return Ok(format!(
            "no existe ninguno de esos subagentes ({}). Esto es lo que hay ahora:\n{}",
            targets.join(", "),
            list_text()
        ));
    }
    Ok(format!(
        "{} marcado(s) para parar: se detienen en menos de un segundo.",
        hechos.join(", ")
    ))
}

/// Para un agente desde el CLI (/agents stop): marca, mata sus procesos y cierra su estado.
pub fn stop_now(id: &str) -> Result<String, String> {
    let targets: Vec<String> = if matches!(id, "todos" | "all" | "*") {
        list()
            .into_iter()
            .filter(|s| is_active(&s.status))
            .map(|s| s.id)
            .collect()
    } else {
        if !valid_id(id) || meta(id).is_none() {
            return Err(format!("no existe el subagente {id}"));
        }
        vec![id.to_string()]
    };
    if targets.is_empty() {
        return Ok("no hay subagentes activos".to_string());
    }
    for t in &targets {
        deactivate(t, "detenido por el usuario");
    }
    Ok(format!("detenido(s): {}", targets.join(", ")))
}

/// Lineas para /agents: los subagentes de esta sesion con su estado.
pub fn status_lines() -> Vec<String> {
    let t = list_text();
    if t == "sin subagentes" {
        Vec::new()
    } else {
        t.lines().map(String::from).collect()
    }
}

/// Sesion de Kiro que sigue viva entre turnos. La usan los compañeros del modo equipo (team.rs):
/// el mismo proceso, permisos de solo lectura y registro en vivo que un subagente, pero recibe un
/// mensaje nuevo en cada turno en vez de morir tras el primero.
pub struct Mate {
    sub: Sub,
    sid: String,
    pub role: &'static str,
}

impl Mate {
    /// stop se consulta cada medio segundo mientras se espera a Kiro; si devuelve true, se abandona.
    pub fn open(
        kind: &str,
        label: &str,
        model: Option<&str>,
        extra: &[(String, String)],
        stop: Box<dyn Fn() -> bool>,
    ) -> Result<Mate, String> {
        let (role, readonly) = profile(kind).ok_or_else(|| format!("rol desconocido: {kind} (usa explore, review, general o un agente de .jarvis/agents)"))?;
        let mut sub = connect(label.to_string(), readonly)?;
        sub.stop = Some(stop);
        let sid = open_session(
            &mut sub,
            model,
            None,
            extra,
            Instant::now() + Duration::from_secs(180),
        )?;
        Ok(Mate { sub, sid, role })
    }

    /// Un turno: manda text y devuelve lo que el modelo dijo despues de su ultima herramienta.
    pub fn prompt(&mut self, text: &str, secs: u64) -> Result<String, String> {
        self.sub.text.clear();
        let deadline = Instant::now() + Duration::from_secs(secs);
        let r = self.sub.request(
            "session/prompt",
            json!({ "sessionId": self.sid, "prompt": [{ "type": "text", "text": text }] }),
            deadline,
        );
        if r.is_err() {
            let _ = self.sub.send(&json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": self.sid } }));
        }
        r?;
        Ok(self.sub.text.trim().to_string())
    }

    pub fn tools(&self) -> u32 {
        self.sub.tools
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Carpeta propia de las pruebas: nunca tocan el ~/.jarvis real.
    pub(super) fn home() -> PathBuf {
        static HOME: OnceLock<PathBuf> = OnceLock::new();
        HOME.get_or_init(|| {
            let d = env::temp_dir().join(format!("real-subagent-tests-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            let _ = fs::create_dir_all(&d);
            d
        })
        .clone()
    }

    /// La carpeta es compartida: las pruebas que tocan el registro van de una en una.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn dentro_de_codemode_las_tareas_se_lanzan_en_segundo_plano() {
        let tarea = json!({ "agent": "explore", "prompt": "mira src" });
        // Fuera de un script se respeta lo que pida el agente.
        assert_eq!(en_segundo_plano_si(&tarea, false), tarea);
        // Dentro de un script nunca se queda esperando: vuelve con el id.
        assert_eq!(en_segundo_plano_si(&tarea, true)["background"], json!(true));
        // Una consulta no se toca.
        let consulta = json!({ "action": "list" });
        assert_eq!(en_segundo_plano_si(&consulta, true), consulta);
        // Quien pide esperar de forma explicita manda.
        let espera = json!({ "agent": "explore", "prompt": "x", "wait": 30 });
        assert_eq!(en_segundo_plano_si(&espera, true), espera);
    }

    fn spec(kind: &str, prompt: &str) -> Spec {
        let (role, readonly) = profile(kind).unwrap();
        Spec {
            kind: kind.to_string(),
            role,
            readonly,
            prompt: prompt.to_string(),
            secs: 60,
            model: None,
            effort: None,
            name: String::new(),
            scope: Vec::new(),
        }
    }

    #[test]
    fn solo_lectura_deja_leer_y_niega_lo_que_cambia() {
        let _serial = serial();
        assert!(allows(false, "bash rm -rf", "execute"));
        assert!(allows(true, "read src/main.rs", ""));
        assert!(allows(true, "Searching the docs", "search"));
        assert!(allows(true, "message", ""));
        assert!(allows(true, "think", "think"));
        assert!(!allows(true, "bash ls", ""));
        assert!(!allows(true, "Read file", "execute"));
        assert!(!allows(true, "write notes.md", "read"));
        assert!(!allows(true, "edit src/main.rs", "edit"));
        assert!(!allows(true, "algo raro", ""));
    }

    #[test]
    fn los_ids_no_se_repiten_y_son_validos() {
        let _serial = serial();
        let a = new_id("explore");
        let b = new_id("explore");
        let c = new_id("mi agente/raro");
        assert_ne!(a, b);
        assert!(valid_id(&a) && valid_id(&b) && valid_id(&c));
        assert!(!valid_id("../x") && !valid_id(""));
    }

    #[test]
    fn el_estado_se_guarda_entero_y_se_cierra_una_vez() {
        let _serial = serial();
        let id = enroll(&spec("explore", "\n  mirar el arbol\nsegunda linea"), true);
        let m = meta(&id).unwrap();
        assert_eq!(m["status"], "corriendo");
        assert_eq!(m["task"], "mirar el arbol");
        assert_eq!(m["orch"], session_key());
        assert!(chat_text(&id).contains("mirar el arbol"));
        set_status(&id, "esperando");
        notify(&id);
        assert!(has_pending());
        finish(&id, true, "informe final");
        assert_eq!(meta(&id).unwrap()["status"], "listo");
        let notes = take_notifications();
        assert!(notes
            .iter()
            .any(|n| n.contains(&id) && n.contains("informe final")));
        assert!(!file(&id, "notify").exists());
    }

    #[test]
    fn parar_deja_el_estado_en_detenido_y_no_en_fallo() {
        let _serial = serial();
        let id = enroll(&spec("general", "tarea"), false);
        stop(&json!({ "id": id })).unwrap();
        finish(&id, false, "cortado");
        assert_eq!(meta(&id).unwrap()["status"], "detenido");
    }

    #[test]
    fn los_mensajes_llegan_al_buzon_y_no_se_pierden() {
        let _serial = serial();
        let id = enroll(&spec("general", "tarea larga"), true);
        assert!(send_message(&id, "lider", "cambia el plan").is_ok());
        assert!(send_message(&id, "lider", "y avisa").is_ok());
        let got = take_messages(&id);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ("lider".to_string(), "cambia el plan".to_string()));
        assert!(take_messages(&id).is_empty());
        send_message("lider", &id, "hecho").unwrap();
        assert!(take_lead_messages()
            .iter()
            .any(|(f, t)| *f == id && t == "hecho"));
        finish(&id, true, "fin");
        assert!(send_message(&id, "lider", "sigues ahi?").is_err());
    }

    #[test]
    fn un_agente_en_primer_plano_no_recibe_mensajes() {
        let _serial = serial();
        let id = enroll(&spec("explore", "tarea"), false);
        let e = send_message(&id, "lider", "hola").unwrap_err();
        assert!(e.contains("primer plano"), "{e}");
        finish(&id, true, "fin");
    }

    #[test]
    fn los_agentes_de_otra_sesion_no_se_ven_ni_se_entregan() {
        let _serial = serial();
        let id = enroll(&spec("explore", "de otra ventana"), true);
        update_meta(&id, |m| m["orch"] = json!("999999999"));
        notify(&id);
        assert!(!list().iter().any(|s| s.id == id));
        assert!(!take_notifications().iter().any(|n| n.contains(&id)));
        assert!(file(&id, "notify").exists());
        shutdown_all();
        assert_eq!(meta(&id).unwrap()["status"], "corriendo");
        let _ = fs::remove_file(file(&id, "notify"));
        update_meta(&id, |m| m["status"] = json!("listo"));
    }

    #[test]
    fn el_lote_se_valida_entero_antes_de_lanzar() {
        let _serial = serial();
        let e = run_batch(&json!({ "tasks": [] })).unwrap_err();
        assert!(e.contains("vacia"));
        let e = run_batch(&json!({ "tasks": [{ "agent": "explore", "prompt": "a" }, { "agent": "no-existe-xyz", "prompt": "b" }] }))
            .unwrap_err();
        assert!(e.contains("tarea 2") && e.contains("no-existe-xyz"), "{e}");
        let e = run_batch(&json!({ "tasks": [{ "agent": "explore" }] })).unwrap_err();
        assert!(e.contains("prompt"), "{e}");
        let many: Vec<Value> = (0..MAX_TASKS + 1)
            .map(|_| json!({ "prompt": "x" }))
            .collect();
        assert!(run_batch(&json!({ "tasks": many })).is_err());
    }

    #[test]
    fn las_tareas_heredan_los_valores_comunes_del_lote() {
        let _serial = serial();
        let base = json!({ "agent": "review", "timeout": 99, "model": "m-comun" });
        let s = spec_from(&json!({ "prompt": "revisa" }), &base).unwrap();
        assert_eq!((s.kind.as_str(), s.secs, s.readonly), ("review", 99, true));
        assert_eq!(s.model.as_deref(), Some("m-comun"));
        let s = spec_from(
            &json!({ "prompt": "haz", "agent": "general", "model": "m-propio" }),
            &base,
        )
        .unwrap();
        assert_eq!((s.kind.as_str(), s.readonly), ("general", false));
        assert_eq!(s.model.as_deref(), Some("m-propio"));
    }

    #[test]
    fn cancelar_una_peticion_para_a_sus_agentes() {
        let _serial = serial();
        let id = enroll(&spec("general", "tarea"), false);
        let req = Some("req-77".to_string());
        track(&req, &id);
        bind_request(req.clone());
        assert!(!request_cancelled());
        cancel_request("req-77");
        assert!(stop_requested(&id));
        assert!(request_cancelled());
        end_request("req-77");
        assert!(!request_cancelled());
        bind_request(None);
        finish(&id, false, "cancelado");
    }

    #[test]
    fn los_informes_de_un_lote_se_reparten_el_espacio() {
        let _serial = serial();
        let big = "x".repeat(40_000);
        let cut = cap_report(&big, 4);
        assert!(cut.len() < 8_000 && cut.contains("recortado"));
        assert_eq!(cap_report("corto", 4), "corto");
    }

    #[test]
    fn la_opcion_de_modelo_se_busca_por_categoria() {
        let _serial = serial();
        let opts =
            json!([{ "id": "mode", "category": "mode" }, { "id": "llm", "category": "model" }]);
        assert_eq!(option_id(&opts, "model", "model"), "llm");
        assert_eq!(option_id(&Value::Null, "model", "model"), "model");
    }
}
