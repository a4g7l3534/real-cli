// Perfiles propios de Real CLI: cada perfil guarda modelo, nivel de pensamiento, modo,
// autonomo, equipo y autocompact, y se aplica de golpe desde /real:profiles.
// Se guardan en ~/.jarvis/profiles.json; el perfil de inicio en ~/.jarvis/profile-startup.
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub model: String,
    pub effort: String,
    /// build, plan u orquestador
    pub mode: String,
    pub autonomo: bool,
    /// Solo dentro de la herramienta codemode (se combina con autonomo)
    pub codemode: bool,
    pub equipo: bool,
    /// 0 = autocompact apagado
    pub autocompact: usize,
    pub note: String,
}

fn dir() -> PathBuf {
    let h = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(h).join(".jarvis")
}

pub fn path() -> PathBuf {
    dir().join("profiles.json")
}

fn startup_path() -> PathBuf {
    dir().join("profile-startup")
}

/// Nombres cortos y sin espacios: se escriben tal cual en /real:profiles usar <nombre>.
pub fn valid_name(n: &str) -> Result<(), String> {
    if n.is_empty() {
        return Err("falta el nombre del perfil".to_string());
    }
    if n.chars().count() > 32 {
        return Err("el nombre del perfil no puede pasar de 32 caracteres".to_string());
    }
    if !n
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "nombre invalido: {n} (solo letras, numeros, - y _)"
        ));
    }
    Ok(())
}

fn norm_mode(m: &str) -> String {
    match m {
        "plan" => "plan".to_string(),
        "orquestador" | "orchestrator" => "orquestador".to_string(),
        _ => "build".to_string(),
    }
}

fn norm_pct(p: usize) -> usize {
    if p == 0 {
        0
    } else {
        p.clamp(30, 95)
    }
}

fn from_value(v: &Value) -> Option<Profile> {
    let name = v["name"].as_str()?.trim().to_string();
    valid_name(&name).ok()?;
    Some(Profile {
        name,
        model: v["model"].as_str().unwrap_or("").to_string(),
        effort: v["effort"].as_str().unwrap_or("").to_string(),
        mode: norm_mode(v["mode"].as_str().unwrap_or("build")),
        autonomo: v["autonomo"].as_bool().unwrap_or(true),
        codemode: v["codemode"].as_bool().unwrap_or(true),
        equipo: v["equipo"].as_bool().unwrap_or(false),
        autocompact: norm_pct(v["autocompact"].as_u64().unwrap_or(40) as usize),
        note: v["note"].as_str().unwrap_or("").to_string(),
    })
}

fn to_value(p: &Profile) -> Value {
    json!({
        "name": p.name,
        "model": p.model,
        "effort": p.effort,
        "mode": norm_mode(&p.mode),
        "autonomo": p.autonomo,
        "codemode": p.codemode,
        "equipo": p.equipo,
        "autocompact": norm_pct(p.autocompact),
        "note": p.note,
    })
}

/// Perfiles guardados, en el orden del archivo. Un archivo roto o ausente devuelve lista vacia.
pub fn load() -> Vec<Profile> {
    let Ok(text) = fs::read_to_string(path()) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let arr = v["profiles"]
        .as_array()
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    arr.iter().filter_map(from_value).collect()
}

/// Escribe la lista entera; antes deja una copia .bak del archivo anterior.
pub fn save(list: &[Profile]) -> Result<(), String> {
    let p = path();
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    if p.is_file() {
        let _ = fs::copy(&p, p.with_extension("json.bak"));
    }
    let body = json!({ "profiles": list.iter().map(to_value).collect::<Vec<Value>>() });
    let text = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = p.with_extension(format!("json.tmp-{}-{stamp}", std::process::id()));
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Err(rename_error) = fs::rename(&tmp, &p) {
        #[cfg(windows)]
        {
            if p.exists() {
                fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))?;
            } else {
                return Err(format!("{}: {rename_error}", p.display()));
            }
        }
        #[cfg(not(windows))]
        {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {rename_error}", p.display()));
        }
    }
    Ok(())
}

pub fn get(name: &str) -> Option<Profile> {
    load()
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
}

/// Crea el perfil o reemplaza el que ya tenia ese nombre, sin moverlo de sitio.
pub fn put(p: &Profile) -> Result<(), String> {
    valid_name(&p.name)?;
    let mut list = load();
    match list
        .iter()
        .position(|x| x.name.eq_ignore_ascii_case(&p.name))
    {
        Some(i) => list[i] = p.clone(),
        None => list.push(p.clone()),
    }
    save(&list)
}

/// Borra un perfil; devuelve false si no existia. Si era el de inicio, lo desactiva.
pub fn remove(name: &str) -> Result<bool, String> {
    let mut list = load();
    let before = list.len();
    list.retain(|p| !p.name.eq_ignore_ascii_case(name));
    if list.len() == before {
        return Ok(false);
    }
    save(&list)?;
    if startup()
        .map(|s| s.eq_ignore_ascii_case(name))
        .unwrap_or(false)
    {
        set_startup(None)?;
    }
    Ok(true)
}

/// Perfil que Real aplica solo al abrirse, si hay uno elegido.
pub fn startup() -> Option<String> {
    let t = fs::read_to_string(startup_path()).ok()?;
    let t = t.trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

pub fn set_startup(name: Option<&str>) -> Result<(), String> {
    let p = startup_path();
    match name {
        Some(n) => {
            valid_name(n)?;
            if let Some(d) = p.parent() {
                fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            fs::write(&p, n).map_err(|e| format!("{}: {e}", p.display()))
        }
        None => match fs::remove_file(&p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", p.display())),
        },
    }
}

/// Resumen de una linea, para las listas y el selector.
pub fn line(p: &Profile) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(if p.model.is_empty() {
        "modelo actual".to_string()
    } else {
        p.model.clone()
    });
    if !p.effort.is_empty() {
        parts.push(format!("pensamiento {}", p.effort));
    }
    parts.push(p.mode.clone());
    if p.autonomo {
        parts.push("autonomo".to_string());
    }
    if p.codemode {
        parts.push("codemode".to_string());
    }
    if p.equipo {
        parts.push("equipo".to_string());
    }
    parts.push(if p.autocompact == 0 {
        "sin autocompact".to_string()
    } else {
        format!("autocompact {}%", p.autocompact)
    });
    if !p.note.is_empty() {
        parts.push(p.note.clone());
    }
    parts.join(" \u{b7} ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombres() {
        assert!(valid_name("rapido").is_ok());
        assert!(valid_name("opus-1m_v2").is_ok());
        assert!(valid_name("").is_err());
        assert!(valid_name("con espacio").is_err());
        assert!(valid_name("ruta/mala").is_err());
    }

    #[test]
    fn ida_y_vuelta() {
        let p = Profile {
            name: "pesado".to_string(),
            model: "claude-opus-5.5".to_string(),
            effort: "high".to_string(),
            mode: "orquestador".to_string(),
            autonomo: true,
            codemode: false,
            equipo: true,
            autocompact: 85,
            note: "para mods".to_string(),
        };
        let v = to_value(&p);
        assert_eq!(from_value(&v).unwrap(), p);
    }

    #[test]
    fn normaliza() {
        assert_eq!(norm_mode("orchestrator"), "orquestador");
        assert_eq!(norm_mode("loquesea"), "build");
        assert_eq!(norm_pct(0), 0);
        assert_eq!(norm_pct(5), 30);
        assert_eq!(norm_pct(99), 95);
    }

    #[test]
    fn valores_rotos() {
        assert!(from_value(&json!({ "model": "x" })).is_none());
        assert!(from_value(&json!({ "name": "mal nombre" })).is_none());
        let p = from_value(&json!({ "name": "base" })).unwrap();
        assert_eq!(p.mode, "build");
        assert_eq!(p.autocompact, 40);
        assert!(p.autonomo);
        assert!(p.codemode, "el modo solo-codemode viene activado");
        assert!(!p.equipo);
    }
}
