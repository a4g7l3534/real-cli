//! Modo solo-codemode (/codemode), combinable con el modo autonomo: cuando esta activo el agente
//! trabaja solo dentro de la herramienta `codemode` (un script de JavaScript que llama a las demas
//! herramientas) y el resto de herramientas deja de existir para el.
//!
//! La marca vive en un archivo por sesion de Real (~/.jarvis/codemode-<pid>.flag) porque la leen
//! procesos distintos: el propio Real y su servidor MCP, que Kiro arranca aparte y solo comparte el
//! pid por JARVIS_ORCH_KEY. Asi se puede activar y desactivar en marcha sin reiniciar la sesion: el
//! servidor MCP avisa a Kiro con tools/list_changed y el agente ve la lista nueva.
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

fn home() -> PathBuf {
    PathBuf::from(
        env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .unwrap_or_default(),
    )
}

/// Marca del modo solo-codemode para la sesion de Real con ese pid.
pub fn flag_path(key: &str) -> PathBuf {
    home().join(".jarvis").join(format!("codemode-{key}.flag"))
}

pub fn enabled(key: &str) -> bool {
    flag_path(key).exists()
}

pub fn set_enabled(key: &str, on: bool) -> bool {
    let p = flag_path(key);
    if !on {
        return fs::remove_file(&p).is_ok() || !p.exists();
    }
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    fs::write(&p, "1").is_ok()
}

pub fn cleanup(key: &str) {
    let _ = fs::remove_file(flag_path(key));
}

/// Borra marcas de sesiones que ya no existen (un cierre brusco deja el archivo).
pub fn prune(max_age: Duration) {
    let dir = home().join(".jarvis");
    let Ok(rd) = fs::read_dir(&dir) else {
        return;
    };
    let now = SystemTime::now();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("codemode-") || !name.ends_with(".flag") {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .and_then(|t| {
                now.duration_since(t)
                    .map_err(|_| std::io::Error::other("futuro"))
            })
            .map(|age| age > max_age)
            .unwrap_or(false);
        if old {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Pid de la sesion de Real, tal como lo recibe el servidor MCP.
pub fn key_from_env() -> Option<String> {
    env::var("JARVIS_ORCH_KEY")
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// Dentro del propio codemode (el puente), de un subagente o de un modo de solo lectura no se filtra
/// nada: el puente necesita todas las herramientas y los subagentes llevan su propia politica.
pub fn only_mode() -> bool {
    if env::var_os("JARVIS_IN_CODEMODE").is_some()
        || env::var_os("JARVIS_SUBAGENT").is_some()
        || env::var_os("JARVIS_READONLY").is_some()
    {
        return false;
    }
    key_from_env().is_some_and(|k| enabled(&k))
}

/// Herramientas que siguen visibles con el modo activo: codemode y todo (el plan es obligatorio y
/// la lista de tareas se consulta en cada turno).
pub fn visible(name: &str) -> bool {
    name == "codemode" || name == "todo"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_codemode_deja_ver_codemode_y_todo() {
        assert!(visible("codemode"));
        assert!(visible("todo"));
        for n in [
            "read", "write", "edit", "bash", "subagent", "harness", "webfetch",
        ] {
            assert!(!visible(n), "{n} no deberia verse en modo solo-codemode");
        }
    }

    #[test]
    fn la_marca_se_crea_y_se_borra() {
        let key = format!("prueba-codemode-{}", std::process::id());
        cleanup(&key);
        assert!(!enabled(&key));
        assert!(set_enabled(&key, true));
        assert!(enabled(&key));
        assert!(set_enabled(&key, false));
        assert!(!enabled(&key));
        assert!(set_enabled(&key, false), "apagar dos veces no es un error");
        cleanup(&key);
    }
}
