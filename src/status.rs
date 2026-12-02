//! Archivo de estado universal (`~/.jarvis/status.json`) para barras de tmux, waybar, polybar,
//! conky y cualquier herramienta de terminal (la idea es de gentle-shell: una sola fuente de
//! verdad que cualquier visor puede leer). Se reescribe atomico (temporal + rename) en cada
//! cambio de estado; `REAL_STATUS=0` lo apaga y `REAL_STATUS_FILE=/ruta` cambia la ruta.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn home() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn path() -> PathBuf {
    if let Some(p) = std::env::var_os("REAL_STATUS_FILE") {
        return PathBuf::from(p);
    }
    home().join(".jarvis").join("status.json")
}

/// `state`: "idle" | "busy" | "asking". `detail`: una linea corta (modelo, permiso pendiente...).
pub fn set(state: &str, detail: &str) {
    if std::env::var_os("REAL_STATUS").as_deref() == Some(std::ffi::OsStr::new("0")) {
        return;
    }
    set_at(&path(), state, detail);
}

fn set_at(p: &PathBuf, state: &str, detail: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let body = serde_json::json!({
        "state": state,
        "detail": detail,
        "pid": std::process::id(),
        "cwd": std::env::current_dir().unwrap_or_default().to_string_lossy(),
        "ts": ts,
    })
    .to_string();
    if let Some(par) = p.parent() {
        let _ = fs::create_dir_all(par);
    }
    // Temporal del mismo directorio + rename: nadie lee un JSON a medias.
    let tmp = p.with_extension("status.tmp");
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escribe_json_atomico_y_legible() {
        let dir = std::env::temp_dir().join(format!(
            "real-status-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let p = dir.join("status.json");
        set_at(&p, "busy", "claude-opus");
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["state"], "busy");
        assert_eq!(v["detail"], "claude-opus");
        assert_eq!(v["pid"], std::process::id());
    }
}
