//! Checkpoints de archivos por turno (la red de seguridad que tienen Claude Code y Gemini CLI).
//!
//! Antes de que `write` o `edit` pisen un archivo, se guarda su contenido previo en
//! `~/.jarvis/checkpoints/<proyecto>/` junto con una linea en `journal.jsonl`. Al terminar cada
//! turno el orquestador escribe una marca (`boundary`), asi que `/rewind` puede devolver todos
//! los archivos tocados ese turno a como estaban antes, y el propio `/rewind` se puede deshacer
//! (el estado previo al rewind queda guardado bajo una marca "antes de /rewind").
//!
//! Limites, igual que en Claude Code: solo se vigila lo que escriben las herramientas `write` y
//! `edit` del servidor jarvis (un `rm` por bash o un borrado hecho fuera del agente no se puede
//! deshacer aqui), y los archivos de mas de 2 MiB no se copian. Para todo lo demas esta git.
//!
//! El journal vive en disco compartido porque el servidor MCP corre en otro proceso; entre
//! procesos se escribe con append atomico y al reescribir se usa temporal + rename.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Tamano maximo de un archivo que se copia al checkpoint.
const MAX_FILE: u64 = 2 * 1024 * 1024;
/// Instantaneas guardadas por proyecto; las mas viejas se descartan.
const MAX_SNAPS: usize = 300;
/// Tope de bytes del directorio de instantaneas de un proyecto.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Las marcas y instantaneas de mas de estos dias se barren al podar.
const MAX_AGE_MS: u64 = 30 * 24 * 3600 * 1000;

fn home() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Hash FNV-1a: estable entre procesos y compilaciones (a diferencia de DefaultHasher).
fn key_for(cwd: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in cwd.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Carpeta de checkpoints de `cwd` bajo `home` (`.jarvis/checkpoints/<hash>`).
fn store_dir(home: &Path, cwd: &Path) -> PathBuf {
    let key = key_for(&cwd.to_string_lossy());
    let dir = home.join(".jarvis").join("checkpoints").join(key);
    let _ = fs::create_dir_all(&dir);
    // Que un humano pueda saber a que proyecto pertenece la carpeta.
    let tag = dir.join("project.txt");
    if !tag.exists() {
        let _ = fs::write(&tag, cwd.to_string_lossy().as_bytes());
    }
    dir
}

fn snap_name(tag: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    format!("snap-{}-{tag}-{nanos:09}-{seq:04}.bin", now_ms())
}

fn append_line(dir: &Path, line: &str) {
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("journal.jsonl"))
    {
        use std::io::Write as _;
        let _ = writeln!(f, "{line}");
    }
}

fn read_journal(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("journal.jsonl"))
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn write_journal(dir: &Path, lines: &[String]) -> Result<(), String> {
    let tmp = dir.join("journal.jsonl.tmp");
    fs::write(&tmp, lines.join("\n") + if lines.is_empty() { "" } else { "\n" })
        .map_err(|e| e.to_string())?;
    fs::rename(&tmp, dir.join("journal.jsonl")).map_err(|e| e.to_string())
}

fn snap_of(dir: &Path, path: &Path) -> Option<String> {
    let md = fs::metadata(path).ok()?;
    if !md.is_file() || md.len() > MAX_FILE {
        return None;
    }
    let name = snap_name("pre");
    match fs::copy(path, dir.join(&name)) {
        Ok(_) => Some(name),
        Err(_) => None,
    }
}

/// Marca el inicio de un turno. La llama el orquestador antes de enviar el prompt.
pub fn turn_boundary(label: &str) {
    let home = home();
    let cwd = std::env::current_dir().unwrap_or_default();
    turn_boundary_in(&home, &cwd, label);
}

pub(crate) fn turn_boundary_in(home: &Path, cwd: &Path, label: &str) {
    let dir = store_dir(home, cwd);
    let label: String = label.chars().take(80).collect();
    let line = serde_json::json!({ "t": "boundary", "ts": now_ms(), "label": label }).to_string();
    append_line(&dir, &line);
}

/// Guarda el estado previo de `path` antes de que una herramienta lo pise. La llaman `write` y
/// `edit` del servidor MCP; nunca debe tumbar la herramienta, asi que se calla los fallos.
pub fn record(path: &Path) {
    if std::env::var_os("REAL_CHECKPOINTS").as_deref() == Some(std::ffi::OsStr::new("0")) {
        return;
    }
    let home = home();
    let cwd = std::env::current_dir().unwrap_or_default();
    record_in(&home, &cwd, path);
}

/// Igual que `record` pero con home y cwd explicitos (para las pruebas).
pub(crate) fn record_in(home: &Path, cwd: &Path, path: &Path) {
    let dir = store_dir(home, cwd);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let ts = now_ms();
    let entry = match fs::metadata(&abs) {
        Ok(md) if md.is_file() => serde_json::json!({
            "t": "edit",
            "ts": ts,
            "path": abs.to_string_lossy(),
            "snap": snap_of(&dir, &abs),
        }),
        Ok(_) => return, // directorios y dispositivos no se tocan
        Err(_) => serde_json::json!({
            "t": "new",
            "ts": ts,
            "path": abs.to_string_lossy(),
        }),
    };
    append_line(&dir, &entry.to_string());
    prune(&dir);
}

/// Pasada de poda: tira instantaneas de mas de 30 dias y recorta a MAX_SNAPS / MAX_BYTES,
/// las mas viejas primero. Best effort: si algo falla se deja estar.
fn prune(dir: &Path) {
    let lines = read_journal(dir);
    let cutoff = now_ms().saturating_sub(MAX_AGE_MS);
    let mut keep: Vec<String> = Vec::with_capacity(lines.len());
    let mut snap_bytes: u64 = 0;
    let mut edits: Vec<(usize, String, u64)> = Vec::new(); // indice en keep, snap, bytes
    for raw in &lines {
        let v: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(_) => continue, // una linea ilegible se tira
        };
        let ts = v["ts"].as_u64().unwrap_or(0);
        if ts < cutoff {
            if let Some(s) = v["snap"].as_str() {
                let _ = fs::remove_file(dir.join(s));
            }
            continue;
        }
        if let Some(s) = v["snap"].as_str() {
            let bytes = fs::metadata(dir.join(s)).map(|m| m.len()).unwrap_or(0);
            snap_bytes += bytes;
            edits.push((keep.len(), s.to_string(), bytes));
        }
        keep.push(raw.clone());
    }
    // Recortar las instantaneas mas viejas de edit antes de pasar de bytes o de numero.
    let mut over_edits = edits.len().saturating_sub(MAX_SNAPS);
    let mut it = edits.iter().cloned();
    while snap_bytes > MAX_BYTES || over_edits > 0 {
        let Some((idx, snap, bytes)) = it.next() else { break };
        keep[idx] = String::new(); // se quita abajo
        let _ = fs::remove_file(dir.join(&snap));
        snap_bytes = snap_bytes.saturating_sub(bytes);
        over_edits = over_edits.saturating_sub(1);
    }
    let before = lines.len();
    let keep: Vec<String> = keep.into_iter().filter(|l| !l.is_empty()).collect();
    if keep.len() != before {
        let _ = write_journal(dir, &keep);
    }
}

/// Marcas guardadas (las 10 ultimas), para `/rewind lista`.
pub fn boundaries() -> Vec<String> {
    let home = home();
    let cwd = std::env::current_dir().unwrap_or_default();
    boundaries_in(&home, &cwd)
}

pub(crate) fn boundaries_in(home: &Path, cwd: &Path) -> Vec<String> {
    let dir = store_dir(home, cwd);
    let lines = read_journal(&dir);
    let mut out: Vec<(u64, String)> = Vec::new();
    for raw in &lines {
        let v: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if v["t"].as_str() == Some("boundary") {
            out.push((
                v["ts"].as_u64().unwrap_or(0),
                v["label"].as_str().unwrap_or("").to_string(),
            ));
        }
    }
    let now = now_ms();
    out.into_iter()
        .rev()
        .take(10)
        .map(|(ts, label)| {
            let age_s = now.saturating_sub(ts) / 1000;
            let age = if age_s < 60 {
                format!("{age_s} s")
            } else if age_s < 3600 {
                format!("{} min", age_s / 60)
            } else {
                format!("{} h", age_s / 3600)
            };
            if label.is_empty() {
                format!("hace {age}")
            } else {
                format!("hace {age} \u{2014} {label}")
            }
        })
        .collect()
}

/// Deshace los cambios de los ultimos `turns` turnos. Devuelve un resumen en una linea.
/// El estado previo al propio rewind queda guardado como una marca mas: otro /rewind lo deshace.
pub fn rewind(turns: usize) -> Result<String, String> {
    let home = home();
    let cwd = std::env::current_dir().unwrap_or_default();
    rewind_in(&home, &cwd, turns)
}

pub(crate) fn rewind_in(home: &Path, cwd: &Path, turns: usize) -> Result<String, String> {
    let dir = store_dir(home, cwd);
    let lines = read_journal(&dir);
    let turns = turns.max(1);
    let mut bpos: Vec<usize> = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let v: serde_json::Value = serde_json::from_str(raw).unwrap_or(serde_json::Value::Null);
        if v["t"].as_str() == Some("boundary") {
            bpos.push(i);
        }
    }
    if bpos.len() < turns {
        return Err(format!(
            "solo hay {} turno(s) con checkpoint en este proyecto",
            bpos.len()
        ));
    }
    let cut = bpos[bpos.len() - turns];
    let after: Vec<serde_json::Value> = lines[cut + 1..]
        .iter()
        .filter_map(|raw| serde_json::from_str(raw).ok())
        .collect();
    if after.iter().all(|v| v["t"].as_str() == Some("boundary")) {
        return Ok("no hubo cambios de archivos en ese turno".to_string());
    }

    // 1) Capturar el estado actual (post-turno) de cada ruta tocada, para poder deshacer el rewind.
    let mut seen: HashSet<String> = HashSet::new();
    let mut undo: Vec<String> = Vec::new();
    for v in &after {
        let is_edit = v["t"].as_str() == Some("edit") || v["t"].as_str() == Some("new");
        let Some(p) = v["path"].as_str() else { continue };
        if !is_edit || !seen.insert(p.to_string()) {
            continue;
        }
        let path = PathBuf::from(p);
        let entry = match fs::metadata(&path) {
            Ok(md) if md.is_file() => {
                let snap = snap_of(&dir, &path);
                serde_json::json!({ "t": "edit", "ts": now_ms(), "path": p, "snap": snap })
            }
            _ => serde_json::json!({ "t": "new", "ts": now_ms(), "path": p }),
        };
        undo.push(entry.to_string());
    }

    // 2) Restaurar en orden inverso: lo ultimo en escribirse se restaura primero.
    let mut restored = 0usize;
    let mut deleted = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    for v in after.iter().rev() {
        let Some(p) = v["path"].as_str() else { continue };
        let path = PathBuf::from(p);
        match v["t"].as_str() {
            Some("edit") => match v["snap"].as_str() {
                Some(snap) if dir.join(snap).exists() => {
                    if let Some(par) = path.parent() {
                        let _ = fs::create_dir_all(par);
                    }
                    match fs::copy(dir.join(snap), &path) {
                        Ok(_) => restored += 1,
                        Err(e) => skipped.push(format!("{p} ({e})")),
                    }
                }
                _ => skipped.push(format!("{p} (archivo demasiado grande o checkpoint ausente)")),
            },
            Some("new") => match fs::remove_file(&path) {
                Ok(()) => deleted += 1,
                Err(_) => {} // ya no existe: no hay nada que deshacer
            },
            _ => {}
        }
    }

    // 3) Reescribir el journal: se conservan las marcas previas al corte y se anexa una marca
    //    "antes de /rewind" con lo capturado en el paso 1 (otro /rewind la deshace).
    let mut keep: Vec<String> = lines[..=cut].to_vec();
    keep.push(
        serde_json::json!({ "t": "boundary", "ts": now_ms(), "label": "antes de /rewind" })
            .to_string(),
    );
    keep.extend(undo);
    // Las instantaneas usadas por el turno deshecho ya no estan referenciadas: se borran.
    for v in &after {
        if let Some(s) = v["snap"].as_str() {
            let _ = fs::remove_file(dir.join(s));
        }
    }
    let _ = write_journal(&dir, &keep);
    prune(&dir);

    let mut out = format!(
        "rewind: {restored} archivo(s) restaurado(s), {deleted} creado(s) en el turno borrado(s)"
    );
    if !skipped.is_empty() {
        out.push_str(&format!("; {} sin checkpoint: {}", skipped.len(), skipped.join(", ")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "real-snapshot-test-{}-{}-{}",
            std::process::id(),
            now_ms(),
            tag
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn rewind_restaura_el_contenido_previo_y_borra_lo_nuevo() {
        let home = tempdir("home");
        let cwd = tempdir("cwd");
        let file = cwd.join("a.txt");
        fs::write(&file, b"original").unwrap();

        turn_boundary_in(&home, &cwd, "turno 1");
        record_in(&home, &cwd, &file);
        fs::write(&file, b"cambiado").unwrap();
        let fresh = cwd.join("b.txt");
        record_in(&home, &cwd, &fresh);
        fs::write(&fresh, b"nuevo").unwrap();

        let out = rewind_in(&home, &cwd, 1).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "original");
        assert!(!fresh.exists());
        assert!(out.contains("1 archivo(s) restaurado(s)"));

        // Un segundo rewind deshace el propio rewind: vuelve el estado post-turno.
        let out = rewind_in(&home, &cwd, 1).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "cambiado");
        assert_eq!(fs::read_to_string(&fresh).unwrap(), "nuevo");
        assert!(out.contains("antes de /rewind") || out.contains("restaurado"));
    }

    #[test]
    fn rewind_sin_suficiente_historia_da_error() {
        let home = tempdir("home2");
        let cwd = tempdir("vacio");
        let err = rewind_in(&home, &cwd, 3).unwrap_err();
        assert!(err.contains("turno"));
    }

    #[test]
    fn fnv_key_es_estable() {
        assert_eq!(key_for("/tmp/x"), key_for("/tmp/x"));
        assert_ne!(key_for("/tmp/x"), key_for("/tmp/y"));
    }
}
