//! Reclamos de escritura: un archivo tiene un solo dueno a la vez dentro de una sesion de Real.
//!
//! Los subagentes trabajan en procesos distintos y comparten el mismo disco, asi que el candado
//! tiene que vivir en disco (`~/.jarvis/claims/`). `write` y `edit` reclaman su ruta antes de
//! tocar el archivo: si otro agente la tiene, se niegan y explican con quien hay que hablar en
//! vez de pisar su trabajo. El reclamo se suelta al terminar el agente, al pararlo o por caducidad.
//!
//! Ademas de reclamar, cada agente puede llevar un ambito (`JARVIS_SCOPE`): la lista de rutas que
//! el orquestador le dejo escribir. Fuera de el, `write` y `edit` se niegan aunque la ruta este
//! libre, que es lo que impide que dos agentes se repartan mal un mismo modulo.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Un reclamo sin refrescarse en este tiempo ya no bloquea: el agente que lo tomo murio o lo dejo.
const TTL: Duration = Duration::from_secs(900);

fn home() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn dir() -> PathBuf {
    home().join(".jarvis").join("claims")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Nombre con el que firma este proceso. El orquestador escribe como "lider"; cada subagente con
/// el nombre que le dio el orquestador (o su id).
pub fn me() -> String {
    if let Ok(n) = std::env::var("JARVIS_NAME") {
        let n = n.trim().to_string();
        if !n.is_empty() {
            return n;
        }
    }
    if let Ok(id) = std::env::var("JARVIS_SUB_ID") {
        let id = id.trim().to_string();
        if !id.is_empty() {
            return id;
        }
    }
    "lider".to_string()
}

/// Sesion de Real duena del reclamo: dos ventanas de Real abiertas a la vez no se pisan.
fn session() -> String {
    for k in ["JARVIS_ORCH_KEY", "JARVIS_LEAD_KEY", "JARVIS_TEAM"] {
        if let Ok(v) = std::env::var(k) {
            let v = v.trim().to_string();
            if !v.is_empty() {
                return v;
            }
        }
    }
    std::process::id().to_string()
}

/// Rutas que este agente tiene permitido escribir, si el orquestador se las fijo.
pub fn scope() -> Option<Vec<String>> {
    let raw = std::env::var("JARVIS_SCOPE").ok()?;
    let list: Vec<String> = raw
        .split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

/// Ruta limpia y absoluta, en la forma en que se comparan los reclamos.
fn norm(p: &Path) -> String {
    let base = std::env::current_dir().unwrap_or_default();
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    let mut out = PathBuf::new();
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    let s = out.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

fn rel(p: &str) -> String {
    let base = std::env::current_dir()
        .map(|d| norm(&d))
        .unwrap_or_default();
    let p = p.to_string();
    if let Some(r) = p.strip_prefix(&format!("{base}/")) {
        return r.to_string();
    }
    if p == base {
        return ".".to_string();
    }
    p
}

/// Compara una ruta relativa con un patron del ambito. Acepta `*` (cualquier trozo), `?` (un
/// caracter) y, sin comodines, prefijo de carpeta (`src/hud` cubre `src/hud.rs` y `src/hud/...`).
fn matches(path: &str, pat: &str) -> bool {
    let pat = pat.trim().trim_start_matches("./").trim_end_matches('/');
    if pat.is_empty() {
        return false;
    }
    if pat == "*" || pat == "**" {
        return true;
    }
    if !pat.contains('*') && !pat.contains('?') {
        return path == pat
            || path.starts_with(&format!("{pat}/"))
            || (path.starts_with(pat) && path[pat.len()..].starts_with('.'));
    }
    // Glob sencillo por segmentos con retroceso (soporta varios '*').
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = path.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}

/// La ruta cae dentro del ambito de escritura de este agente.
pub fn in_scope(p: &Path) -> bool {
    let Some(sc) = scope() else { return true };
    let path = rel(&norm(p));
    sc.iter().any(|pat| matches(&path, pat))
}

fn key_for(path: &str) -> String {
    let mut h = DefaultHasher::new();
    session().hash(&mut h);
    path.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn lock_path(path: &str) -> PathBuf {
    dir().join(format!("{}.lock", key_for(path)))
}

fn age_secs(at: u64) -> u64 {
    now_ms().saturating_sub(at) / 1000
}

#[derive(Clone)]
struct Holder {
    agent: String,
    at: u64,
    pid: u64,
}

fn read_holder(p: &Path) -> Option<Holder> {
    let t = fs::read_to_string(p).ok()?;
    let v: serde_json::Value = serde_json::from_str(&t).ok()?;
    let at = v["at"].as_u64().unwrap_or(0);
    let holder = Holder {
        agent: v["agent"].as_str().unwrap_or("?").to_string(),
        at,
        pid: v["pid"].as_u64().unwrap_or(0),
    };
    let fresh = now_ms().saturating_sub(at) < TTL.as_millis() as u64;
    let alive = holder.pid == 0
        || holder.pid == std::process::id() as u64
        || crate::team::alive(holder.pid as u32);
    if fresh && alive {
        Some(holder)
    } else {
        None
    }
}

/// Toma la ruta para este agente. Devuelve Ok si puede escribir y Err con la explicacion si la
/// tiene otro: el mensaje esta pensado para que el agente entienda que debe coordinar y no insistir.
pub fn claim(p: &Path) -> Result<(), String> {
    if !in_scope(p) {
        let sc = scope().unwrap_or_default().join(", ");
        return Err(format!(
            "fuera de tu ambito de escritura: {} no esta en [{}]. No la edites: pide ese cambio al agente que la tiene con la herramienta message, o avisa a lider de que el reparto de rutas no cubre esto.",
            rel(&norm(p)),
            sc
        ));
    }
    let path = norm(p);
    let me = me();
    let _ = fs::create_dir_all(dir());
    let lp = lock_path(&path);
    for _ in 0..2 {
        if let Some(h) = read_holder(&lp) {
            if h.agent != me {
                return Err(format!(
                    "{} lo esta editando {} (hace {}s). No lo toques: mandale un mensaje con la herramienta message (to: {}) con lo que necesitas y sigue con otra parte, o pide a lider que lo reasigne.",
                    rel(&path),
                    h.agent,
                    age_secs(h.at),
                    h.agent
                ));
            }
        }
        let body = serde_json::json!({
            "path": rel(&path), "full": path, "agent": me,
            "at": now_ms(), "pid": std::process::id(), "orch": session()
        })
        .to_string();
        // El reclamo se escribe aparte y se mueve con rename: el lector nunca ve un archivo a medias.
        let tmp = dir().join(format!(".{}.tmp-{}", key_for(&path), std::process::id()));
        if fs::write(&tmp, &body).is_err() {
            let _ = fs::write(&lp, &body);
            return Ok(());
        }
        if fs::rename(&tmp, &lp).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
        // Carrera perdida contra otro proceso: se relee una vez y, si sigue libre, se escribe directo.
        if read_holder(&lp).is_some_and(|h| h.agent != me) {
            continue;
        }
        let _ = fs::write(&lp, body);
        return Ok(());
    }
    Err(format!(
        "{} se esta disputando con otro agente; espera un momento y vuelve a intentarlo",
        rel(&path)
    ))
}

/// Suelta todo lo que reclamo un agente (al terminar, al fallar o al pararlo).
pub fn release_agent(agent: &str) -> usize {
    let Ok(rd) = fs::read_dir(dir()) else {
        return 0;
    };
    let mut n = 0usize;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("lock") {
            continue;
        }
        let own = fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|v| {
                v["agent"].as_str() == Some(agent) && v["orch"].as_str() == Some(&session())
            });
        if own {
            let _ = fs::remove_file(&p);
            n += 1;
        }
    }
    n
}

/// Quien tiene ahora cada ruta de esta sesion, para que el orquestador reparta sin adivinar.
pub fn owners() -> Vec<(String, String, u64)> {
    let Ok(rd) = fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("lock") {
            continue;
        }
        let Some(t) = fs::read_to_string(&p).ok() else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else {
            continue;
        };
        if v["orch"].as_str() != Some(&session()) {
            continue;
        }
        let Some(agent) = v["agent"].as_str() else {
            continue;
        };
        let path = v["path"].as_str().unwrap_or("?");
        let at = v["at"].as_u64().unwrap_or(0);
        if now_ms().saturating_sub(at) < TTL.as_millis() as u64 {
            out.push((agent.to_string(), path.to_string(), age_secs(at)));
        }
    }
    out.sort();
    out
}

/// Linea para el orquestador: quien tiene que rutas antes de repartir trabajo nuevo.
pub fn board() -> String {
    let o = owners();
    if o.is_empty() {
        return "ningun archivo reclamado ahora mismo".to_string();
    }
    let lines: Vec<String> = o
        .iter()
        .map(|(a, p, s)| format!("- {p} \u{2190} {a} ({s}s)"))
        .collect();
    format!("archivos reclamados:\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn globs_and_prefixes() {
        assert!(matches("src/hud.rs", "src/hud.rs"));
        assert!(matches("src/hud/render.rs", "src/hud"));
        assert!(matches("src/hud.rs", "src/*.rs"));
        assert!(matches("a/b/c.rs", "a/**/c.rs"));
        assert!(!matches("src/team.rs", "src/hud.rs"));
        assert!(!matches("docs/readme.md", "src"));
    }

    /// Un archivo con otro dueno se niega y el mensaje dice con quien hay que hablar.
    #[test]
    fn a_file_with_another_owner_is_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let path = Path::new("claims-test-file.rs");
        let full = norm(path);
        let lp = lock_path(&full);
        let _ = fs::create_dir_all(dir());
        let _ = fs::write(
            &lp,
            serde_json::json!({
                "path": rel(&full), "full": full, "agent": "backend",
                "at": now_ms(), "pid": std::process::id(), "orch": session()
            })
            .to_string(),
        );
        // El dueno es otro agente vivo: este no puede escribir.
        let e = claim(path).unwrap_err();
        assert!(e.contains("backend"), "{e}");
        // Al terminarlo, la ruta queda libre.
        let n = release_agent("backend");
        assert_eq!(n, 1);
        assert!(claim(path).is_ok(), "la ruta deberia quedar libre");
        let n = release_agent(&me());
        assert!(n >= 1);
    }
}
