//! Modo equipo (/equipo), como Agent Teams de DeepSeek Harness: compañeros con nombre que conservan su
//! propia sesion de Kiro, un tablero de tareas compartido (un grafo sin ciclos con revision para
//! compare-and-set) y mensajes entre ellos. Un subagente da un resultado y muere; un compañero sigue
//! vivo, atiende su buzon y puede ser dueño de tareas.
//!
//! El estado vive en archivos, en ~/.jarvis/teams/<pid de Real>/, porque lo tocan procesos distintos:
//! el servidor MCP del lider (uno por sesion, sin memoria compartida), cada compañero
//! (`real --teammate <equipo> <nombre>`, que mantiene viva su sesion de Kiro) y el propio Real, que
//! lo limpia al salir. Cada lectura-modificacion-escritura va bajo un bloqueo (.lock con create_new).

use serde_json::{json, Value};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Nombre del lider en mensajes y dueños de tareas.
pub const LEAD: &str = "lider";
const MAX_DEFAULT: usize = 5;
const TURN_SECS: u64 = 900;
const WAIT_DEFAULT: u64 = 240;
const WAIT_MAX: u64 = 1800;
const REPORT_MAX: usize = 8000;
const LOCK_WAIT: Duration = Duration::from_secs(6);
const LOCK_STALE: Duration = Duration::from_secs(20);

const TEAM_COMMON: &str = "You are a teammate in a jarvis-code agent team. The lead is called \"lider\"; you see nothing of its conversation, only your task and the messages you receive. Use the tools of the jarvis MCP server. Never rely on your training knowledge for versions, APIs, commands or configuration: search the web for the current documentation first and list the sources and versions you used. Team tools: team_message sends a message to the lead or to another teammate by name, team_task lists the shared board and claims or completes tasks (always pass the revision you read; a stale revision means someone else changed the task, so list again), team_status shows the team. The team shares one copy of the project: write only inside the paths of your task and never touch files another teammate owns. Changing a task wakes nobody: send a team_message when someone has to act on it. The message tool also reaches background subagents by id and broadcasts to all of them with \"todos\"; their replies reach the lead between turns. No greetings or thanks: communicate only to request data, hand off work or report errors. After three exchanges with the same peer about the same point, escalate to lider instead of looping. You cannot create teammates or subagents. When you finish a piece of work, complete its task and end your turn with a short report: it reaches the lead automatically. Later messages arrive as new turns in this same session.";

// ---------- rutas y marcas ----------

fn home() -> PathBuf {
    PathBuf::from(
        env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .unwrap_or_default(),
    )
}

fn root() -> PathBuf {
    home().join(".jarvis").join("teams")
}

fn dir(team: &str) -> PathBuf {
    root().join(team)
}

/// Marca del modo equipo para el Real con ese pid (la crea /equipo on).
pub fn flag_path(key: &str) -> PathBuf {
    home().join(".jarvis").join(format!("team-{key}.flag"))
}

/// Marcador que crea /equipo off para desactivar el modo equipo.
fn off_path(key: &str) -> PathBuf {
    home().join(".jarvis").join(format!("team-{key}.off"))
}

/// El equipo nace activo: no hace falta escribir /equipo on. Solo /equipo off lo apaga.
pub fn enabled(key: &str) -> bool {
    !off_path(key).exists()
}

pub fn set_enabled(key: &str, on: bool) -> bool {
    let on_flag = flag_path(key);
    let off = off_path(key);
    if let Some(d) = off.parent() {
        let _ = fs::create_dir_all(d);
    }
    if on {
        let _ = fs::remove_file(&off);
        fs::write(&on_flag, "1").is_ok()
    } else {
        let _ = fs::remove_file(&on_flag);
        fs::write(&off, "1").is_ok()
    }
}

// ---------- quien llama ----------

#[derive(Clone, Debug, PartialEq)]
pub struct Caller {
    pub team: String,
    pub name: String,
}

impl Caller {
    fn lead(&self) -> bool {
        self.name == LEAD
    }
}

/// Miembro del equipo que usa las herramientas, segun el entorno del servidor MCP: un compañero lleva
/// JARVIS_TEAM y JARVIS_TEAM_MEMBER; el lider, JARVIS_ORCH_KEY (el pid de Real) con la marca puesta.
/// Un subagente normal no ve el equipo.
pub fn caller() -> Option<Caller> {
    let var = |k: &str| {
        env::var(k)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if let (Some(team), Some(name)) = (var("JARVIS_TEAM"), var("JARVIS_TEAM_MEMBER")) {
        return Some(Caller { team, name });
    }
    if env::var_os("JARVIS_SUBAGENT").is_some() {
        return None;
    }
    let key = var("JARVIS_ORCH_KEY")?;
    enabled(&key).then(|| Caller {
        team: key,
        name: LEAD.to_string(),
    })
}

// ---------- tablero ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum St {
    Pending,
    InProgress,
    InReview,
    Blocked,
    Completed,
    Deleted,
}

impl St {
    fn as_str(self) -> &'static str {
        match self {
            St::Pending => "pending",
            St::InProgress => "in_progress",
            St::InReview => "in_review",
            St::Blocked => "blocked",
            St::Completed => "completed",
            St::Deleted => "deleted",
        }
    }

    fn parse(s: &str) -> Option<St> {
        match s {
            "pending" => Some(St::Pending),
            "in_progress" => Some(St::InProgress),
            "in_review" => Some(St::InReview),
            "blocked" => Some(St::Blocked),
            "completed" => Some(St::Completed),
            "deleted" => Some(St::Deleted),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: String,
    pub revision: u64,
    pub subject: String,
    pub description: String,
    pub status: St,
    pub owner: Option<String>,
    pub blocked_by: Vec<String>,
    pub write_scopes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub next: u64,
    pub tasks: Vec<Task>,
}

impl Default for Board {
    fn default() -> Self {
        Board {
            next: 1,
            tasks: Vec::new(),
        }
    }
}

/// Cambios de team_task update; None deja el campo como esta.
#[derive(Default, Debug)]
pub struct Patch {
    pub subject: Option<String>,
    pub description: Option<String>,
    pub blocked_by: Option<Vec<String>>,
    pub write_scopes: Option<Vec<String>>,
    pub status: Option<St>,
    pub owner: Option<String>,
}

/// Prefijo de ruta comparable: barras normales, sin "./" delante ni "/" detras. "" es todo el proyecto.
fn norm_scope(s: &str) -> String {
    let t = s.trim().replace('\\', "/");
    let t = t.trim_start_matches("./").trim_end_matches('/');
    if t == "." {
        String::new()
    } else {
        t.to_string()
    }
}

/// Dos prefijos se solapan si uno contiene al otro (en Windows sin distinguir mayusculas).
fn overlap(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    a.is_empty()
        || b.is_empty()
        || a == b
        || b.starts_with(&format!("{a}/"))
        || a.starts_with(&format!("{b}/"))
}

impl Board {
    fn idx(&self, id: &str) -> Result<usize, String> {
        self.tasks
            .iter()
            .position(|t| t.id == id)
            .ok_or_else(|| format!("no existe la tarea {id}"))
    }

    fn status_of(&self, id: &str) -> Option<St> {
        self.tasks.iter().find(|t| t.id == id).map(|t| t.status)
    }

    /// Lista para empezar: todo lo que la bloquea esta completed.
    pub fn ready(&self, t: &Task) -> bool {
        t.blocked_by
            .iter()
            .all(|b| self.status_of(b) == Some(St::Completed))
    }

    /// Camino from -> ... -> to siguiendo blockedBy, si existe.
    fn path(&self, from: &str, to: &str, seen: &mut HashSet<String>) -> Option<Vec<String>> {
        if from == to {
            return Some(vec![to.to_string()]);
        }
        if !seen.insert(from.to_string()) {
            return None;
        }
        let t = self.tasks.iter().find(|t| t.id == from)?;
        for b in &t.blocked_by {
            if let Some(mut p) = self.path(b, to, seen) {
                p.insert(0, from.to_string());
                return Some(p);
            }
        }
        None
    }

    /// Los bloqueos deben existir, no estar borrados y no cerrar un ciclo con id.
    fn check_blockers(&self, id: &str, blockers: &[String]) -> Result<(), String> {
        for b in blockers {
            if b == id {
                return Err(format!("{id} no puede bloquearse a s\u{ed} misma"));
            }
            match self.status_of(b) {
                None => return Err(format!("blockedBy: no existe la tarea {b}")),
                Some(St::Deleted) => return Err(format!("blockedBy: {b} est\u{e1} borrada")),
                _ => {}
            }
        }
        for b in blockers {
            if let Some(p) = self.path(b, id, &mut HashSet::new()) {
                return Err(format!(
                    "blockedBy crear\u{ed}a un ciclo: {id} -> {}",
                    p.join(" -> ")
                ));
            }
        }
        Ok(())
    }

    pub fn create(
        &mut self,
        subject: &str,
        description: &str,
        blocked_by: Vec<String>,
        write_scopes: Vec<String>,
    ) -> Result<Task, String> {
        if subject.trim().is_empty() {
            return Err("falta 'subject' (el asunto de la tarea)".to_string());
        }
        let id = format!("task-{}", self.next.max(1));
        self.check_blockers(&id, &blocked_by)?;
        let t = Task {
            id,
            revision: 1,
            subject: subject.trim().to_string(),
            description: description.trim().to_string(),
            status: St::Pending,
            owner: None,
            blocked_by: dedup(blocked_by),
            write_scopes: dedup(write_scopes.iter().map(|s| norm_scope(s)).collect()),
        };
        self.next = self.next.max(1) + 1;
        self.tasks.push(t.clone());
        Ok(t)
    }

    /// Compare-and-set: la tarea existe, no esta borrada y sigue en la revision que leyo quien llama.
    fn cas(&self, id: &str, rev: u64) -> Result<usize, String> {
        let i = self.idx(id)?;
        let t = &self.tasks[i];
        if t.status == St::Deleted {
            return Err(format!("{id} est\u{e1} borrada"));
        }
        if t.revision != rev {
            return Err(format!("revisi\u{f3}n desfasada en {id}: mandaste {rev} y la actual es {}. Otro miembro la cambi\u{f3}; vuelve a leerla con team_task list.", t.revision));
        }
        Ok(i)
    }

    fn bump(&mut self, i: usize) -> Task {
        self.tasks[i].revision += 1;
        self.tasks[i].clone()
    }

    pub fn claim(&mut self, id: &str, rev: u64, who: &str) -> Result<Task, String> {
        let i = self.cas(id, rev)?;
        let t = &self.tasks[i];
        if t.status != St::Pending {
            let owner = t
                .owner
                .as_deref()
                .map(|o| format!(", due\u{f1}o {o}"))
                .unwrap_or_default();
            return Err(format!(
                "{id} no est\u{e1} pendiente (estado {}{owner})",
                t.status.as_str()
            ));
        }
        if !self.ready(t) {
            let open: Vec<&str> = t
                .blocked_by
                .iter()
                .filter(|b| self.status_of(b) != Some(St::Completed))
                .map(String::as_str)
                .collect();
            return Err(format!(
                "{id} est\u{e1} bloqueada hasta que terminen: {}",
                open.join(", ")
            ));
        }
        self.tasks[i].status = St::InProgress;
        self.tasks[i].owner = Some(who.to_string());
        Ok(self.bump(i))
    }

    pub fn complete(&mut self, id: &str, rev: u64, who: &str) -> Result<Task, String> {
        let i = self.cas(id, rev)?;
        let t = &self.tasks[i];
        if !matches!(t.status, St::InProgress | St::InReview) {
            return Err(format!(
                "{id} no est\u{e1} en curso ni en revision (estado {}); recl\u{e1}mala antes con claim",
                t.status.as_str()
            ));
        }
        if who != LEAD && t.owner.as_deref() != Some(who) {
            return Err(format!(
                "{id} es de {}, no tuya",
                t.owner.as_deref().unwrap_or("nadie")
            ));
        }
        self.tasks[i].status = St::Completed;
        Ok(self.bump(i))
    }

    /// Borrar deja una lapida (deleted). No se puede si otra tarea viva la espera.
    pub fn delete(&mut self, id: &str, rev: u64) -> Result<Task, String> {
        let i = self.cas(id, rev)?;
        let waiting: Vec<&str> = self
            .tasks
            .iter()
            .filter(|t| t.status != St::Deleted && t.blocked_by.iter().any(|b| b == id))
            .map(|t| t.id.as_str())
            .collect();
        if !waiting.is_empty() {
            return Err(format!(
                "no se puede borrar {id}: la esperan {}. Quita antes ese blockedBy.",
                waiting.join(", ")
            ));
        }
        self.tasks[i].status = St::Deleted;
        self.tasks[i].owner = None;
        Ok(self.bump(i))
    }

    pub fn update(&mut self, id: &str, rev: u64, p: Patch) -> Result<Task, String> {
        let i = self.cas(id, rev)?;
        if let Some(b) = &p.blocked_by {
            self.check_blockers(id, b)?;
        }
        if p.status == Some(St::Deleted) {
            return Err("para borrar usa action delete".to_string());
        }
        let mut t = self.tasks[i].clone();
        if let Some(s) = p.subject.filter(|s| !s.trim().is_empty()) {
            t.subject = s.trim().to_string();
        }
        if let Some(d) = p.description {
            t.description = d.trim().to_string();
        }
        if let Some(b) = p.blocked_by {
            t.blocked_by = dedup(b);
        }
        if let Some(w) = p.write_scopes {
            t.write_scopes = dedup(w.iter().map(|s| norm_scope(s)).collect());
        }
        if let Some(o) = p.owner.filter(|o| !o.trim().is_empty()) {
            t.owner = Some(o.trim().to_string());
        }
        match p.status {
            Some(St::Pending) => t.owner = None,
            Some(St::InProgress) if t.owner.is_none() => {
                return Err(format!("para poner {id} en curso indica owner"))
            }
            Some(s) => t.status = s,
            None => {}
        }
        if p.status == Some(St::Pending) {
            t.status = St::Pending;
        }
        self.tasks[i] = t;
        Ok(self.bump(i))
    }

    /// Avisos de rutas compartidas con otras tareas abiertas (writeScopes es orientativo, no bloquea).
    pub fn warnings(&self, t: &Task) -> Vec<String> {
        let mut out = Vec::new();
        for o in &self.tasks {
            if o.id == t.id || matches!(o.status, St::Completed | St::Deleted) {
                continue;
            }
            for a in &t.write_scopes {
                for b in &o.write_scopes {
                    if overlap(a, b) {
                        let show = |s: &str| {
                            if s.is_empty() {
                                "(todo el proyecto)".to_string()
                            } else {
                                s.to_string()
                            }
                        };
                        out.push(format!(
                            "{} comparte {} con {} ({})",
                            t.id,
                            show(a),
                            o.id,
                            show(b)
                        ));
                    }
                }
            }
        }
        out
    }

    fn line(&self, t: &Task) -> String {
        let state = match (t.status, &t.owner) {
            (St::InProgress, Some(o)) => format!("in_progress, due\u{f1}o {o}"),
            (s, _) => s.as_str().to_string(),
        };
        let mut s = format!("{} r{} [{state}] {}", t.id, t.revision, t.subject);
        if t.status == St::Pending {
            s.push_str(if self.ready(t) {
                " \u{b7} lista"
            } else {
                " \u{b7} bloqueada"
            });
        }
        if !t.blocked_by.is_empty() {
            s.push_str(&format!(" \u{b7} blockedBy {}", t.blocked_by.join(", ")));
        }
        if !t.write_scopes.is_empty() {
            s.push_str(&format!(" \u{b7} rutas {}", t.write_scopes.join(", ")));
        }
        if !t.description.is_empty() {
            s.push_str(&format!("\n    {}", t.description.replace('\n', "\n    ")));
        }
        s
    }

    /// Vista del tablero sin las lapidas, con disponibilidad y avisos de solape.
    pub fn view(&self) -> String {
        let live: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|t| t.status != St::Deleted)
            .collect();
        if live.is_empty() {
            return "tablero vac\u{ed}o".to_string();
        }
        let mut o: Vec<String> = live.iter().map(|t| self.line(t)).collect();
        let mut seen = HashSet::new();
        for t in &live {
            for w in self.warnings(t) {
                let mut key: Vec<&str> = w.split(' ').filter(|x| x.starts_with("task-")).collect();
                key.sort();
                if seen.insert(key.join("|")) {
                    o.push(format!("aviso: {w}"));
                }
            }
        }
        o.join("\n")
    }

    fn from_value(v: &Value) -> Result<Board, String> {
        let next = v["next"].as_u64().ok_or("falta 'next'")?;
        let arr = v["tasks"].as_array().ok_or("falta 'tasks'")?;
        let strs = |x: &Value| -> Vec<String> {
            x.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut tasks = Vec::with_capacity(arr.len());
        for t in arr {
            tasks.push(Task {
                id: t["id"].as_str().ok_or("tarea sin 'id'")?.to_string(),
                revision: t["revision"].as_u64().ok_or("tarea sin 'revision'")?,
                subject: t["subject"].as_str().unwrap_or("").to_string(),
                description: t["description"].as_str().unwrap_or("").to_string(),
                status: St::parse(t["status"].as_str().unwrap_or(""))
                    .ok_or("tarea con 'status' desconocido")?,
                owner: t["owner"].as_str().map(String::from),
                blocked_by: strs(&t["blockedBy"]),
                write_scopes: strs(&t["writeScopes"]),
            });
        }
        Ok(Board { next, tasks })
    }

    fn to_value(&self) -> Value {
        let tasks: Vec<Value> = self
            .tasks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id, "revision": t.revision, "subject": t.subject, "description": t.description,
                    "status": t.status.as_str(), "owner": t.owner, "blockedBy": t.blocked_by, "writeScopes": t.write_scopes
                })
            })
            .collect();
        json!({ "next": self.next, "tasks": tasks })
    }
}

fn dedup(v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

// ---------- miembros ----------

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub name: String,
    pub role: String,
    pub status: String,
    pub error: Option<String>,
    pub pid: u32,
    pub task: String,
    pub model: Option<String>,
}

/// iniciando, activo e inactivo cuentan para el limite; fallido y cerrado ya no.
fn is_live(status: &str) -> bool {
    matches!(status, "iniciando" | "activo" | "inactivo")
}

fn is_working(status: &str) -> bool {
    matches!(status, "iniciando" | "activo")
}

pub fn valid_name(n: &str) -> Result<(), String> {
    let ok = !n.is_empty()
        && n.len() <= 32
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !n.starts_with('-');
    if !ok {
        return Err(format!("nombre no v\u{e1}lido: {n:?}. Usa de 1 a 32 letras, n\u{fa}meros o guiones (sin espacios ni acentos)"));
    }
    if ["lider", "lead", "todos", "all", "equipo"].contains(&n.to_lowercase().as_str()) {
        return Err(format!("el nombre {n} est\u{e1} reservado"));
    }
    Ok(())
}

/// Nombre valido, nunca usado en este equipo (tampoco por uno que fallo) y por debajo del limite.
pub fn check_spawn(members: &[Member], name: &str, max: usize) -> Result<(), String> {
    valid_name(name)?;
    if let Some(m) = members.iter().find(|m| m.name.eq_ignore_ascii_case(name)) {
        return Err(format!("el nombre {} ya se us\u{f3} en este equipo (estado {}); los nombres no se reutilizan, elige otro", m.name, m.status));
    }
    let live = members.iter().filter(|m| is_live(&m.status)).count();
    if live >= max {
        return Err(format!("l\u{ed}mite de compa\u{f1}eros activos alcanzado ({live} de {max}). Cierra alguno con team_close o sube JARVIS_TEAM_MAX."));
    }
    Ok(())
}

fn max_members() -> usize {
    env::var("JARVIS_TEAM_MAX")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(MAX_DEFAULT)
        .min(20)
}

fn member_value(m: &Member) -> Value {
    json!({ "name": m.name, "role": m.role, "status": m.status, "error": m.error, "pid": m.pid, "task": m.task, "model": m.model })
}

fn member_from(v: &Value) -> Option<Member> {
    Some(Member {
        name: v["name"].as_str()?.to_string(),
        role: v["role"].as_str().unwrap_or("general").to_string(),
        status: v["status"].as_str().unwrap_or("fallido").to_string(),
        error: v["error"].as_str().map(String::from),
        pid: v["pid"].as_u64().unwrap_or(0) as u32,
        task: v["task"].as_str().unwrap_or("").to_string(),
        model: v["model"].as_str().map(String::from),
    })
}

// ---------- archivos ----------

struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn lock(d: &Path) -> Result<Lock, String> {
    fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    let p = d.join(".lock");
    let t0 = Instant::now();
    loop {
        match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(mut f) => {
                let _ = write!(f, "{}", std::process::id());
                return Ok(Lock(p));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                // Un bloqueo viejo es de un proceso que murio con el tomado.
                let old = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|a| a > LOCK_STALE);
                if old {
                    let _ = fs::remove_file(&p);
                    continue;
                }
                if t0.elapsed() > LOCK_WAIT {
                    return Err(format!("el equipo est\u{e1} bloqueado por otro proceso ({}); int\u{e9}ntalo de nuevo", p.display()));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
}

fn with<T>(team: &str, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    let d = dir(team);
    let _l = lock(&d)?;
    f(&d)
}

/// Escribe en un temporal y lo renombra encima, asi nadie lee un archivo a medias.
fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))
}

fn load_board(d: &Path) -> Result<Board, String> {
    let p = d.join("tasks.json");
    let Ok(text) = fs::read_to_string(&p) else {
        return Ok(Board::default());
    };
    let bad = |why: String| {
        format!("{} est\u{e1} vac\u{ed}o o corrupto ({why}). No se toca; la copia anterior est\u{e1} en tasks.json.bak", p.display())
    };
    if text.trim().is_empty() {
        return Err(bad("sin contenido".to_string()));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
    Board::from_value(&v).map_err(bad)
}

fn save_board(d: &Path, b: &Board) -> Result<(), String> {
    let p = d.join("tasks.json");
    if p.exists() {
        fs::copy(&p, d.join("tasks.json.bak"))
            .map_err(|e| format!("no pude guardar tasks.json.bak: {e}"))?;
    }
    write_atomic(
        &p,
        &serde_json::to_string_pretty(&b.to_value()).unwrap_or_default(),
    )
}

fn load_members(d: &Path) -> Result<Vec<Member>, String> {
    let p = d.join("members.json");
    let Ok(text) = fs::read_to_string(&p) else {
        return Ok(Vec::new());
    };
    let v: Value =
        serde_json::from_str(&text).map_err(|e| format!("{} corrupto: {e}", p.display()))?;
    Ok(v.as_array()
        .map(|a| a.iter().filter_map(member_from).collect())
        .unwrap_or_default())
}

fn save_members(d: &Path, m: &[Member]) -> Result<(), String> {
    let v = Value::Array(m.iter().map(member_value).collect());
    write_atomic(
        &d.join("members.json"),
        &serde_json::to_string_pretty(&v).unwrap_or_default(),
    )
}

/// Lee members.json sin bloqueo (se escribe con rename, nunca queda a medias).
fn members(team: &str) -> Vec<Member> {
    load_members(&dir(team)).unwrap_or_default()
}

fn set_state(team: &str, name: &str, status: &str, error: Option<String>) {
    let _ = with(team, |d| {
        let mut ms = load_members(d)?;
        if let Some(m) = ms.iter_mut().find(|m| m.name == name) {
            // Un cerrado o fallido no vuelve a la vida aunque el compañero termine su turno despues.
            if !is_live(&m.status) && is_live(status) {
                return Ok(());
            }
            m.status = status.to_string();
            if error.is_some() {
                m.error = error;
            }
        }
        save_members(d, &ms)
    });
}

// ---------- buzones ----------

#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub from: String,
    pub text: String,
    pub at: String,
}

fn inbox(d: &Path, name: &str) -> PathBuf {
    d.join(format!("inbox-{name}.jsonl"))
}

/// Manda un mensaje. El destino es el lider o un compañero vivo.
pub fn post(team: &str, from: &str, to: &str, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("el mensaje est\u{e1} vac\u{ed}o".to_string());
    }
    with(team, |d| {
        if to != LEAD {
            let ms = load_members(d)?;
            let m = ms
                .iter()
                .find(|m| m.name == to)
                .ok_or_else(|| format!("no hay ning\u{fa}n compa\u{f1}ero llamado {to}"))?;
            if !is_live(&m.status) {
                return Err(format!(
                    "{to} est\u{e1} {} y ya no recibe mensajes",
                    m.status
                ));
            }
        }
        let line = json!({ "from": from, "text": text, "at": utc_now() }).to_string();
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(inbox(d, to))
            .map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| e.to_string())
    })
}

/// Saca y devuelve los mensajes pendientes de name.
fn take(team: &str, name: &str) -> Result<Vec<Msg>, String> {
    with(team, |d| {
        let p = inbox(d, name);
        let Ok(text) = fs::read_to_string(&p) else {
            return Ok(Vec::new());
        };
        let _ = fs::remove_file(&p);
        Ok(text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|v| Msg {
                from: v["from"].as_str().unwrap_or("?").to_string(),
                text: v["text"].as_str().unwrap_or("").to_string(),
                at: v["at"].as_str().unwrap_or("").to_string(),
            })
            .collect())
    })
}

/// Fecha y hora UTC en ISO 8601, sin dependencias (algoritmo de dias civiles de Howard Hinnant).
fn utc_now() -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    utc(s)
}

fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

// ---------- procesos ----------

#[cfg(windows)]
mod os {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    const QUERY_LIMITED: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ACCESS_DENIED: u32 = 5;

    pub fn alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        // SAFETY: OpenProcess no toca memoria nuestra; el handle se cierra antes de salir.
        unsafe {
            let h = OpenProcess(QUERY_LIMITED, 0, pid);
            if h.is_null() {
                // Sin permiso para abrirlo: existe, pero es de otro usuario o esta elevado.
                return GetLastError() == ACCESS_DENIED;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }
}

#[cfg(not(windows))]
mod os {
    pub fn alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        if std::path::Path::new("/proc/self").exists() {
            return std::path::Path::new(&format!("/proc/{pid}")).exists();
        }
        // macOS y BSD no tienen /proc: kill -0 no manda ninguna senal, solo dice si el proceso existe.
        // Lanza un proceso, asi que la respuesta se recuerda dos segundos: hay bucles que preguntan
        // varias veces por segundo.
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        static SEEN: Mutex<Vec<(u32, Instant, bool)>> = Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|(_, at, _)| at.elapsed() < Duration::from_secs(2));
        if let Some((_, _, up)) = seen.iter().find(|(p, _, _)| *p == pid) {
            return *up;
        }
        let up = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        seen.push((pid, Instant::now(), up));
        up
    }
}

pub use os::alive;

/// Mata el proceso y todo lo que lanzo (el agente ACP, npx y sus servidores MCP).
pub fn kill_tree(pid: u32) {
    if pid == 0 || !alive(pid) {
        return;
    }
    #[cfg(windows)]
    {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c.creation_flags(0x0800_0000);
        let _ = c.status();
    }
    #[cfg(not(windows))]
    {
        // Primero el grupo entero (los agentes se lanzan como lideres de grupo: npx, node y sus
        // servidores MCP caen con el); despues el proceso, por si no era lider de ningun grupo.
        for target in [format!("-{pid}"), pid.to_string()] {
            let _ = Command::new("kill")
                .args(["-TERM", "--", &target])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Lanza `real --teammate <equipo> <nombre>` en segundo plano.
fn spawn_process(team: &str, name: &str) -> Result<u32, String> {
    spawn_detached(&["--teammate", team, name], &[])
}

/// Lanza este mismo ejecutable como proceso suelto, sin tuberias heredadas. En Windows intenta salir
/// del job del servidor MCP (CREATE_BREAKAWAY_FROM_JOB) para que el motor no se lo lleve al reiniciar
/// ese servidor; en Unix va en su propio grupo de procesos para poder matarlo con todo lo que lance.
pub fn spawn_detached(args: &[&str], envs: &[(String, String)]) -> Result<u32, String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let cwd = env::current_dir().map_err(|e| e.to_string())?;
    let make = || {
        let mut c = Command::new(&exe);
        c.args(args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in envs {
            c.env(k, v);
        }
        c
    };
    #[cfg(windows)]
    {
        // Sin quitar la herencia, el proceso se queda con la tuberia por la que el motor habla con este
        // servidor MCP y el motor no ve que el servidor se cerro (mismo arreglo que los jobs en segundo plano).
        let saved = crate::jobs::hinh::lock();
        let mut c = make();
        c.creation_flags(0x0800_0000 | 0x0100_0000);
        let first = c.spawn();
        let r = match first {
            Ok(ch) => Ok(ch.id()),
            Err(_) => {
                let mut c = make();
                c.creation_flags(0x0800_0000);
                c.spawn()
                    .map(|ch| ch.id())
                    .map_err(|e| format!("{}: {e}", exe.display()))
            }
        };
        crate::jobs::hinh::restore(&saved);
        r
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let mut c = make();
        c.process_group(0);
        let ch = c.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
        let pid = ch.id();
        // Se recoge al terminar para no dejar un zombi colgando de este proceso.
        std::thread::spawn(move || {
            let mut ch = ch;
            let _ = ch.wait();
        });
        Ok(pid)
    }
}

// ---------- ciclo de vida desde Real ----------

/// Detiene a todos los compañeros vivos (Esc del usuario, /equipo off o salida). Devuelve cuantos.
pub fn cancel_all(team: &str, why: &str) -> usize {
    if !dir(team).exists() {
        return 0;
    }
    let pids = with(team, |d| {
        let mut ms = load_members(d)?;
        let mut pids = Vec::new();
        for m in ms.iter_mut().filter(|m| is_live(&m.status)) {
            m.status = "cerrado".to_string();
            m.error = Some(why.to_string());
            pids.push((m.name.clone(), m.pid));
        }
        save_members(d, &ms)?;
        Ok(pids)
    })
    .unwrap_or_default();
    for (name, pid) in &pids {
        kill_tree(*pid);
        crate::subagent::live(name, &format!("\u{2717} detenido: {why}"));
    }
    if !pids.is_empty() {
        let _ = post(team, "equipo", LEAD, &format!("equipo detenido: {why}"));
    }
    pids.len()
}

/// Al salir de Real: mata a los compañeros y borra el estado y la marca.
pub fn shutdown(team: &str) {
    cancel_all(team, "Real se cerr\u{f3}");
    let _ = fs::remove_dir_all(dir(team));
    let _ = fs::remove_file(flag_path(team));
}

/// Equipos y marcas de Reals que ya no existen (se cerraron de golpe).
pub fn cleanup_orphans() {
    if let Ok(rd) = fs::read_dir(root()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if alive(pid) {
                continue;
            }
            for m in load_members(&e.path()).unwrap_or_default() {
                if is_live(&m.status) {
                    kill_tree(m.pid);
                }
            }
            let _ = fs::remove_dir_all(e.path());
        }
    }
    if let Ok(rd) = fs::read_dir(home().join(".jarvis")) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let pid = n
                .strip_prefix("team-")
                .and_then(|r| r.strip_suffix(".flag").or_else(|| r.strip_suffix(".off")))
                .and_then(|p| p.parse::<u32>().ok());
            if pid.is_some_and(|p| !alive(p)) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

/// Resumen corto para la cabecera de la pantalla completa; vacio con el modo apagado.
pub fn summary(team: &str) -> String {
    static CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);
    if let Ok(g) = CACHE.lock() {
        if let Some((t, s)) = g.as_ref() {
            if t.elapsed() < Duration::from_secs(1) {
                return s.clone();
            }
        }
    }
    let s = if !enabled(team) {
        String::new()
    } else {
        let ms = members(team);
        let live = ms.iter().filter(|m| is_live(&m.status)).count();
        let busy = ms.iter().filter(|m| is_working(&m.status)).count();
        let b = load_board(&dir(team)).unwrap_or_default();
        let open: Vec<&Task> = b.tasks.iter().filter(|t| t.status != St::Deleted).collect();
        let done = open.iter().filter(|t| t.status == St::Completed).count();
        format!(
            "EQUIPO {busy}/{live} trabajando \u{b7} {done}/{} tareas",
            open.len()
        )
    };
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), s.clone()));
    }
    s
}

fn roster(ms: &[Member]) -> String {
    if ms.is_empty() {
        return "sin compa\u{f1}eros".to_string();
    }
    ms.iter()
        .map(|m| {
            let err = m
                .error
                .as_deref()
                .map(|e| format!(" \u{b7} {e}"))
                .unwrap_or_default();
            format!("{} ({}) {}{err}", m.name, m.role, m.status)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Texto de /equipo sin argumentos: compañeros, tablero y avisos.
pub fn report(team: &str) -> String {
    let b = load_board(&dir(team))
        .map(|b| b.view())
        .unwrap_or_else(|e| e);
    format!(
        "Compa\u{f1}eros:\n{}\n\nTareas:\n{b}",
        roster(&members(team))
    )
}

// ---------- herramientas MCP ----------

fn def(name: &str, desc: &str, props: Value, req: &[&str]) -> Value {
    json!({ "name": name, "description": desc, "inputSchema": { "type": "object", "properties": props, "required": req } })
}

/// Herramientas que ve quien llama: el lider todas, un compañero solo mensajes, tablero y estado.
pub fn defs() -> Vec<Value> {
    let Some(c) = caller() else { return Vec::new() };
    let task_props = json!({
        "action": { "type": "string", "description": if c.lead() { "create, update, claim, complete, delete or list" } else { "list, claim or complete" } },
        "id": { "type": "string", "description": "task id, like task-3" },
        "revision": { "type": "integer", "description": "revision you last read (compare-and-set)" },
        "subject": { "type": "string" }, "description": { "type": "string" },
        "blockedBy": { "type": "array", "items": { "type": "string" } },
        "writeScopes": { "type": "array", "items": { "type": "string" }, "description": "advisory path prefixes this task writes" },
        "status": { "type": "string", "description": "update only: pending (release), in_progress, in_review (QA), blocked or completed" },
        "owner": { "type": "string", "description": "update only: assign the task to a teammate (with status in_progress)" }
    });
    let mut v = vec![
        def("team_message", "Send a message to a teammate by name or to the lead (\"lider\"). Task changes wake nobody: message whoever has to act.", json!({ "to": { "type": "string" }, "text": { "type": "string" } }), &["to", "text"]),
        def("team_task", "Shared task board of the team (a DAG). Every change needs the revision you read; a stale revision fails, so list and retry. A task is ready when all of blockedBy are completed.", task_props, &["action"]),
        def("team_status", "Show the teammates, their state, the task board and write-scope overlap warnings.", json!({}), &[]),
    ];
    if c.lead() {
        v.push(def("team_spawn", "Create a named teammate: a persistent Kiro session with its own context that keeps working across messages and can own tasks. role: explore or review (read-only), general (edits and runs commands) or a custom agent from .jarvis/agents. It sees nothing of this conversation, so task must be complete, with paths and the files it may write. Names are permanent and never reused.", json!({ "name": { "type": "string", "description": "letters, digits and dashes" }, "role": { "type": "string" }, "task": { "type": "string" }, "model": { "type": "string" } }), &["name", "task"]));
        v.push(def("team_wait", "Wait for messages from the team, or until the named teammates (all by default) stop working. Returns what arrived and the state of each teammate. timeout in seconds (default 240).", json!({ "names": { "type": "array", "items": { "type": "string" } }, "timeout": { "type": "integer" } }), &[]));
        v.push(def("team_close", "Close a teammate by name, or all of them with name \"todos\". Do it when the work is done.", json!({ "name": { "type": "string" } }), &["name"]));
    }
    v
}

pub fn is_team_tool(name: &str) -> bool {
    matches!(
        name,
        "team_spawn" | "team_message" | "team_wait" | "team_task" | "team_status" | "team_close"
    )
}

pub fn run_tool(name: &str, a: &Value) -> Result<String, String> {
    let c = caller().ok_or("el modo equipo est\u{e1} apagado (el usuario lo activa con /equipo on); solo lo usan el l\u{ed}der y sus compa\u{f1}eros")?;
    let lead_only = || -> Result<(), String> {
        if c.lead() {
            Ok(())
        } else {
            Err(format!("{name} es solo para el l\u{ed}der"))
        }
    };
    match name {
        "team_spawn" => {
            lead_only()?;
            t_spawn(&c, a)
        }
        "team_message" => {
            let to = a["to"].as_str().ok_or("falta 'to'")?.trim();
            let text = a["text"].as_str().ok_or("falta 'text'")?;
            if to == c.name {
                return Err("no puedes mandarte un mensaje a ti mismo".to_string());
            }
            post(&c.team, &c.name, to, text)?;
            crate::subagent::live(
                &c.name,
                &format!(
                    "\u{2709} a {to}: {}",
                    text.chars().take(140).collect::<String>()
                ),
            );
            Ok(format!("mensaje entregado a {to}"))
        }
        "team_wait" => {
            lead_only()?;
            t_wait(&c, a)
        }
        "team_task" => t_task(&c, a),
        "team_status" => Ok(format!(
            "{}\n\n{}",
            report(&c.team),
            if c.lead() {
                ""
            } else {
                "(eres un compa\u{f1}ero: puedes listar, reclamar y completar tareas)"
            }
        )
        .trim_end()
        .to_string()),
        "team_close" => {
            lead_only()?;
            t_close(&c, a["name"].as_str().ok_or("falta 'name'")?.trim())
        }
        other => Err(format!("herramienta desconocida: {other}")),
    }
}

fn t_spawn(c: &Caller, a: &Value) -> Result<String, String> {
    let name = a["name"].as_str().ok_or("falta 'name'")?.trim().to_string();
    let role = a["role"]
        .as_str()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or("general")
        .to_string();
    let task = a["task"].as_str().ok_or("falta 'task'")?.trim().to_string();
    if task.is_empty() {
        return Err("falta 'task': el compa\u{f1}ero no ve esta conversaci\u{f3}n".to_string());
    }
    let (_, readonly) = crate::subagent::profile(&role).ok_or_else(|| {
        format!(
            "rol desconocido: {role} (usa explore, review, general o un agente de .jarvis/agents)"
        )
    })?;
    let model = a["model"]
        .as_str()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(String::from);
    let max = max_members();
    with(&c.team, |d| {
        let mut ms = load_members(d)?;
        check_spawn(&ms, &name, max)?;
        ms.push(Member {
            name: name.clone(),
            role: role.clone(),
            status: "iniciando".to_string(),
            error: None,
            pid: 0,
            task: task.clone(),
            model: model.clone(),
        });
        save_members(d, &ms)
    })?;
    let pid = match spawn_process(&c.team, &name) {
        Ok(p) => p,
        Err(e) => {
            set_state(
                &c.team,
                &name,
                "fallido",
                Some(format!("no arranc\u{f3}: {e}")),
            );
            return Err(format!("{name} no arranc\u{f3}: {e}"));
        }
    };
    with(&c.team, |d| {
        let mut ms = load_members(d)?;
        if let Some(m) = ms.iter_mut().find(|m| m.name == name) {
            m.pid = pid;
        }
        save_members(d, &ms)
    })?;
    crate::subagent::live(
        "equipo",
        &format!(
            "{name} ({role}{}) creado",
            if readonly { ", solo lectura" } else { "" }
        ),
    );
    Ok(format!("compa\u{f1}ero {name} creado con rol {role}{}. Trabaja en segundo plano y te mandar\u{e1} su informe al terminar cada turno: esp\u{e9}ralo con team_wait. El nombre {name} ya no se puede reutilizar.", if readonly { " (solo lectura)" } else { "" }))
}

fn t_wait(c: &Caller, a: &Value) -> Result<String, String> {
    let names: Vec<String> = a["names"]
        .as_array()
        .map(|v| {
            v.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let secs = a["timeout"]
        .as_u64()
        .unwrap_or(WAIT_DEFAULT)
        .clamp(1, WAIT_MAX);
    let ms = members(&c.team);
    if let Some(n) = names.iter().find(|n| !ms.iter().any(|m| &m.name == *n)) {
        return Err(format!("no hay ning\u{fa}n compa\u{f1}ero llamado {n}"));
    }
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let msgs = take(&c.team, LEAD)?;
        let ms = members(&c.team);
        let watched: Vec<&Member> = ms
            .iter()
            .filter(|m| names.is_empty() || names.contains(&m.name))
            .collect();
        let working = watched.iter().any(|m| is_working(&m.status));
        if !msgs.is_empty() {
            let body: Vec<String> = msgs
                .iter()
                .map(|m| format!("de {} ({}):\n{}", m.from, m.at, m.text))
                .collect();
            return Ok(format!("{}\n\nEquipo:\n{}", body.join("\n\n"), roster(&ms)));
        }
        if !working {
            return Ok(format!(
                "sin mensajes nuevos y nadie trabajando.\n\nEquipo:\n{}",
                roster(&ms)
            ));
        }
        if !enabled(&c.team) {
            return Ok("el modo equipo se apag\u{f3} mientras esperabas".to_string());
        }
        if Instant::now() >= deadline {
            return Ok(format!("sin mensajes en {secs} s; siguen trabajando. Vuelve a llamar a team_wait o mira team_status.\n\nEquipo:\n{}", roster(&ms)));
        }
        thread::sleep(Duration::from_millis(400));
    }
}

fn strs(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| {
        a.iter()
            .filter_map(|s| s.as_str().map(String::from))
            .collect()
    })
}

fn t_task(c: &Caller, a: &Value) -> Result<String, String> {
    let action = a["action"].as_str().ok_or("falta 'action'")?;
    if !c.lead() && !matches!(action, "list" | "claim" | "complete") {
        return Err(format!(
            "un compa\u{f1}ero solo puede list, claim y complete (pediste {action})"
        ));
    }
    if action == "list" {
        return load_board(&dir(&c.team)).map(|b| b.view());
    }
    let id = || {
        a["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("falta 'id'")
    };
    let rev = || {
        a["revision"]
            .as_u64()
            .ok_or("falta 'revision' (la que leiste con list)")
    };
    let res = with(&c.team, |d| {
        let mut b = load_board(d)?;
        let t = match action {
            "create" => b.create(
                a["subject"].as_str().unwrap_or(""),
                a["description"].as_str().unwrap_or(""),
                strs(&a["blockedBy"]).unwrap_or_default(),
                strs(&a["writeScopes"]).unwrap_or_default(),
            )?,
            "claim" => b.claim(id()?, rev()?, &c.name)?,
            "complete" => b.complete(id()?, rev()?, &c.name)?,
            "delete" => b.delete(id()?, rev()?)?,
            "update" => {
                let status = match a["status"].as_str() {
                    Some(s) => {
                        Some(St::parse(s).ok_or_else(|| format!("status desconocido: {s}"))?)
                    }
                    None => None,
                };
                let p = Patch {
                    subject: a["subject"].as_str().map(String::from),
                    description: a["description"].as_str().map(String::from),
                    blocked_by: strs(&a["blockedBy"]),
                    write_scopes: strs(&a["writeScopes"]),
                    status,
                    owner: a["owner"].as_str().map(String::from),
                };
                b.update(id()?, rev()?, p)?
            }
            other => {
                return Err(format!(
                    "action desconocida: {other} (create, update, claim, complete, delete o list)"
                ))
            }
        };
        save_board(d, &b)?;
        let warn = b.warnings(&t);
        Ok((b.line(&t), warn))
    })?;
    crate::subagent::live(
        &c.name,
        &format!("tablero {action}: {}", res.0.lines().next().unwrap_or("")),
    );
    let mut out = format!("ok: {}", res.0);
    for w in res.1 {
        out.push_str(&format!(
            "\naviso: {w} (writeScopes es orientativo, no bloquea: repartid las rutas)"
        ));
    }
    Ok(out)
}

fn t_close(c: &Caller, name: &str) -> Result<String, String> {
    let all = matches!(name, "todos" | "all");
    let closed = with(&c.team, |d| {
        let mut ms = load_members(d)?;
        if !all && !ms.iter().any(|m| m.name == name) {
            return Err(format!("no hay ning\u{fa}n compa\u{f1}ero llamado {name}"));
        }
        let mut out = Vec::new();
        for m in ms
            .iter_mut()
            .filter(|m| (all || m.name == name) && is_live(&m.status))
        {
            m.status = "cerrado".to_string();
            out.push((m.name.clone(), m.pid));
        }
        save_members(d, &ms)?;
        Ok(out)
    })?;
    for (n, pid) in &closed {
        kill_tree(*pid);
        crate::subagent::live(n, "\u{2717} cerrado por el l\u{ed}der");
    }
    if closed.is_empty() {
        return Ok("no hab\u{ed}a nadie vivo que cerrar".to_string());
    }
    Ok(format!(
        "cerrados: {}",
        closed
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

// ---------- proceso del compañero ----------

/// `real --teammate <equipo> <nombre>`: mantiene viva la sesion de Kiro del compañero y atiende su buzon.
pub fn cli_entry() -> Option<ExitCode> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("--teammate") {
        return None;
    }
    let (Some(team), Some(name)) = (args.get(1), args.get(2)) else {
        return Some(ExitCode::FAILURE);
    };
    Some(teammate(team, name))
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut o: String = s.chars().take(n).collect();
    o.push_str("\n[...recortado]");
    o
}

fn turn_secs() -> u64 {
    env::var("JARVIS_TEAM_TIMEOUT")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(TURN_SECS)
        .clamp(30, 7200)
}

fn teammate(team: &str, name: &str) -> ExitCode {
    // El servidor MCP del compañero no debe creerse el lider (ni el orquestador) de Real.
    env::remove_var("JARVIS_ORCH_KEY");
    env::set_var("JARVIS_TEAM", team);
    env::set_var("JARVIS_TEAM_MEMBER", name);
    let lead: u32 = team.parse().unwrap_or(0);
    let Some(me) = members(team).into_iter().find(|m| m.name == name) else {
        return ExitCode::FAILURE;
    };
    let (t2, n2) = (team.to_string(), name.to_string());
    let stop = move || {
        !alive(lead)
            || members(&t2)
                .iter()
                .find(|m| m.name == n2)
                .map_or(true, |m| !is_live(&m.status))
    };
    let extra = vec![
        ("JARVIS_TEAM".to_string(), team.to_string()),
        ("JARVIS_TEAM_MEMBER".to_string(), name.to_string()),
    ];
    let mut mate = match crate::subagent::Mate::open(
        &me.role,
        name,
        me.model.as_deref(),
        &extra,
        Box::new(stop.clone()),
    ) {
        Ok(m) => m,
        Err(e) => {
            set_state(team, name, "fallido", Some(format!("no arranc\u{f3}: {e}")));
            let _ = post(team, name, LEAD, &format!("no pude arrancar: {e}"));
            crate::subagent::live(name, &format!("\u{2717} no arranc\u{f3}: {e}"));
            return ExitCode::FAILURE;
        }
    };
    crate::subagent::live(
        name,
        &format!(
            "inicia ({}): {}",
            me.role,
            me.task
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect::<String>()
        ),
    );
    let secs = turn_secs();
    let mut next = Some(format!(
        "{TEAM_COMMON}{}{}{}\n\nYour name: {name}\n\nTask:\n{}",
        mate.role,
        crate::style::VOICE,
        crate::style::AUTHORSHIP,
        me.task
    ));
    loop {
        if let Some(text) = next.take() {
            set_state(team, name, "activo", None);
            match mate.prompt(&text, secs) {
                Ok(said) => {
                    let said = if said.is_empty() {
                        "(turno terminado sin texto)".to_string()
                    } else {
                        said
                    };
                    let _ = post(
                        team,
                        name,
                        LEAD,
                        &format!(
                            "[fin de turno, {} herramientas]\n{}",
                            mate.tools(),
                            clip(&said, REPORT_MAX)
                        ),
                    );
                    crate::subagent::live(name, "\u{2713} turno terminado, esperando mensajes");
                    set_state(team, name, "inactivo", None);
                }
                Err(_) if stop() => break,
                Err(e) => {
                    let why = if e.contains("timeout") {
                        format!("se colg\u{f3}: sin respuesta en {secs} s")
                    } else {
                        e
                    };
                    set_state(team, name, "fallido", Some(why.clone()));
                    let _ = post(team, name, LEAD, &format!("fall\u{e9}: {why}"));
                    crate::subagent::live(name, &format!("\u{2717} fall\u{f3}: {why}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        if stop() {
            break;
        }
        thread::sleep(Duration::from_millis(500));
        match take(team, name) {
            Ok(msgs) if !msgs.is_empty() => {
                let body: Vec<String> = msgs
                    .iter()
                    .map(|m| format!("From {} ({}):\n{}", m.from, m.at, m.text))
                    .collect();
                next = Some(format!("[team messages]\n{}", body.join("\n\n")));
            }
            _ => {}
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board3() -> Board {
        let mut b = Board::default();
        b.create("modelo", "", vec![], vec!["src/model".into()])
            .unwrap();
        b.create("api", "", vec!["task-1".into()], vec!["src/api".into()])
            .unwrap();
        b.create("ui", "", vec!["task-2".into()], vec!["src/ui".into()])
            .unwrap();
        b
    }

    #[test]
    fn create_numbers_tasks_and_starts_at_revision_one() {
        let b = board3();
        assert_eq!(
            b.tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["task-1", "task-2", "task-3"]
        );
        assert!(b
            .tasks
            .iter()
            .all(|t| t.revision == 1 && t.status == St::Pending));
        assert_eq!(b.next, 4);
    }

    #[test]
    fn create_rejects_missing_or_deleted_blockers() {
        let mut b = board3();
        assert!(b
            .create("x", "", vec!["task-9".into()], vec![])
            .unwrap_err()
            .contains("no existe la tarea task-9"));
        b.create("suelta", "", vec![], vec![]).unwrap();
        b.delete("task-4", 1).unwrap();
        assert!(b
            .create("y", "", vec!["task-4".into()], vec![])
            .unwrap_err()
            .contains("borrada"));
        assert!(b.create("  ", "", vec![], vec![]).is_err());
    }

    #[test]
    fn cas_lets_the_first_claim_win_and_rejects_the_stale_one() {
        let mut b = board3();
        let t = b.claim("task-1", 1, "ana").unwrap();
        assert_eq!(
            (t.revision, t.status, t.owner.as_deref()),
            (2, St::InProgress, Some("ana"))
        );
        let e = b.claim("task-1", 1, "luis").unwrap_err();
        assert!(
            e.contains("revisi\u{f3}n desfasada en task-1: mandaste 1 y la actual es 2"),
            "{e}"
        );
    }

    #[test]
    fn blocked_task_cannot_be_claimed_until_blockers_complete() {
        let mut b = board3();
        assert!(!b.ready(&b.tasks[1].clone()));
        assert!(b
            .claim("task-2", 1, "ana")
            .unwrap_err()
            .contains("bloqueada hasta que terminen: task-1"));
        b.claim("task-1", 1, "ana").unwrap();
        b.complete("task-1", 2, "ana").unwrap();
        assert!(b.ready(&b.tasks[1].clone()));
        assert_eq!(
            b.claim("task-2", 1, "luis").unwrap().owner.as_deref(),
            Some("luis")
        );
    }

    #[test]
    fn only_the_owner_or_the_lead_completes() {
        let mut b = board3();
        b.claim("task-1", 1, "ana").unwrap();
        assert!(b
            .complete("task-1", 2, "luis")
            .unwrap_err()
            .contains("es de ana"));
        assert_eq!(b.complete("task-1", 2, LEAD).unwrap().status, St::Completed);
        assert!(b
            .complete("task-2", 1, LEAD)
            .unwrap_err()
            .contains("no est\u{e1} en curso"));
    }

    #[test]
    fn cycles_are_rejected_with_the_path() {
        let mut b = board3();
        let e = b
            .update(
                "task-1",
                1,
                Patch {
                    blocked_by: Some(vec!["task-3".into()]),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(
            e,
            "blockedBy crear\u{ed}a un ciclo: task-1 -> task-3 -> task-2 -> task-1"
        );
        let e = b
            .update(
                "task-2",
                1,
                Patch {
                    blocked_by: Some(vec!["task-2".into()]),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(e.contains("no puede bloquearse a s\u{ed} misma"));
        assert_eq!(
            b.tasks[0].revision, 1,
            "un cambio rechazado no sube la revisi\u{f3}n"
        );
    }

    #[test]
    fn delete_leaves_a_tombstone_and_protects_dependents() {
        let mut b = board3();
        assert!(b
            .delete("task-1", 1)
            .unwrap_err()
            .contains("la esperan task-2"));
        let t = b.delete("task-3", 1).unwrap();
        assert_eq!((t.status, t.revision), (St::Deleted, 2));
        assert!(!b.view().contains("task-3"));
        assert!(b.claim("task-3", 2, "ana").unwrap_err().contains("borrada"));
    }

    #[test]
    fn update_assigns_and_releases() {
        let mut b = board3();
        let t = b
            .update(
                "task-1",
                1,
                Patch {
                    status: Some(St::InProgress),
                    owner: Some("ana".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            (t.status, t.owner.as_deref(), t.revision),
            (St::InProgress, Some("ana"), 2)
        );
        let t = b
            .update(
                "task-1",
                2,
                Patch {
                    status: Some(St::Pending),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!((t.status, t.owner, t.revision), (St::Pending, None, 3));
        assert!(b
            .update(
                "task-2",
                1,
                Patch {
                    status: Some(St::InProgress),
                    ..Default::default()
                }
            )
            .is_err());
    }

    #[test]
    fn overlapping_write_scopes_are_reported() {
        let mut b = Board::default();
        b.create("a", "", vec![], vec!["src\\ui\\".into()]).unwrap();
        b.create("b", "", vec![], vec!["./SRC/ui/panel.rs".into()])
            .unwrap();
        b.create("c", "", vec![], vec!["src/uikit".into()]).unwrap();
        let w = b.warnings(&b.tasks[0].clone());
        assert_eq!(
            w,
            vec!["task-1 comparte src/ui con task-2 (SRC/ui/panel.rs)".to_string()]
        );
        assert_eq!(b.view().matches("aviso:").count(), 1);
        assert!(overlap("", "lo/que/sea"));
    }

    #[test]
    fn board_round_trips_through_json() {
        let mut b = board3();
        b.claim("task-1", 1, "ana").unwrap();
        let back = Board::from_value(&b.to_value()).unwrap();
        assert_eq!(back, b);
        assert!(Board::from_value(&json!({ "tasks": [] })).is_err());
    }

    #[test]
    fn names_are_validated_unique_and_limited() {
        assert!(valid_name("qa-1").is_ok());
        for bad in [
            "",
            "con espacio",
            "a\u{f1}o",
            "-x",
            "a/b",
            "lider",
            "TODOS",
            &"x".repeat(33),
        ] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
        let m = |n: &str, s: &str| Member {
            name: n.into(),
            role: "general".into(),
            status: s.into(),
            error: None,
            pid: 0,
            task: String::new(),
            model: None,
        };
        let ms = vec![
            m("ana", "activo"),
            m("luis", "fallido"),
            m("eva", "inactivo"),
        ];
        assert!(check_spawn(&ms, "LUIS", 5)
            .unwrap_err()
            .contains("no se reutilizan"));
        assert!(check_spawn(&ms, "pepe", 5).is_ok());
        assert!(check_spawn(&ms, "pepe", 2)
            .unwrap_err()
            .contains("l\u{ed}mite de compa\u{f1}eros activos alcanzado (2 de 2)"));
    }

    #[test]
    fn utc_dates_are_correct() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_795_000_000), "2026-11-18T11:06:40Z");
    }

    #[test]
    fn files_lock_back_up_and_report_corruption() {
        let d = env::temp_dir().join(format!("real_team_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let mut b = board3();
        save_board(&d, &b).unwrap();
        b.claim("task-1", 1, "ana").unwrap();
        save_board(&d, &b).unwrap();
        let bak: Value =
            serde_json::from_str(&fs::read_to_string(d.join("tasks.json.bak")).unwrap()).unwrap();
        assert_eq!(bak["tasks"][0]["revision"], 1);
        assert_eq!(load_board(&d).unwrap(), b);
        fs::write(d.join("tasks.json"), "").unwrap();
        let e = load_board(&d).unwrap_err();
        assert!(
            e.contains("vac\u{ed}o o corrupto") && e.contains("tasks.json.bak"),
            "{e}"
        );
        let l = lock(&d).unwrap();
        let t0 = Instant::now();
        let second = std::thread::spawn({
            let d = d.clone();
            move || lock(&d).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(100));
        drop(l);
        assert!(second.join().unwrap().is_ok());
        assert!(t0.elapsed() >= Duration::from_millis(100));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn this_process_is_alive_and_a_bogus_pid_is_not() {
        assert!(alive(std::process::id()));
        assert!(!alive(0));
        assert!(!alive(4_000_000_000));
    }
}
