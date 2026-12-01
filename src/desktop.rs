use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

pub const VERSION: &str = "1.3.1";

pub const PROMPT: &str = " Mode COMPUTER USE: the desktop tool lets you see and operate the desktop apps of this machine through agent-desktop, which reads the OS accessibility tree instead of guessing pixels, and Real draws the blue agent cursor where each action lands so the user can follow you. Use it when the task needs a desktop app; files, code and the web keep their own tools. Before the first desktop action in a conversation, read [\"skills\",\"get\",\"desktop\"] and [\"skills\",\"get\",\"platform\"] and follow them over anything you remember. Work in the loop: list-apps or launch, snapshot (-i --compact; --skeleton first and --root into one region for dense apps), act on a qualified ref exactly as printed, then observe again to verify before the next step. After STALE_REF, AMBIGUOUS_TARGET or SNAPSHOT_NOT_FOUND take a fresh snapshot; repeat an action only when disposition.retry is safe, otherwise read the live state first; use wait instead of sleeping. Actions stay headless by default and never move the user's pointer or focus: prefer set-value to write text, and set headed:true only when the user allowed physical input or asked for it, never as a reflex after a headless failure. Pass secrets through stdin with --stdin, and keep snapshot, clipboard and screenshot content out of your answer unless the task needs it.";

const DESC: &str = "Computer use: run one agent-desktop command against the desktop apps of this machine (OS accessibility tree) inside the session Real opened, with the blue agent cursor drawn where each action lands. args: the command first, then its flags, without the binary name and without --session, e.g. [\"snapshot\",\"--app\",\"notepad.exe\",\"-i\",\"--compact\"] or [\"click\",\"@s8f3k2p9:e8\"]. Start with [\"skills\",\"get\",\"desktop\"] and [\"skills\",\"get\",\"platform\"]; [\"<command>\",\"--help\"] lists the flags. Returns the JSON envelope; an error envelope comes back as a tool error with error.code and error.disposition (repeat only when retry is safe). headed:true adds the global --headed flag (focus, real pointer, keystrokes): only when the user allowed physical input. stdin: text piped to type, set-value or clipboard-set when args include --stdin. timeout: seconds (default 120, max 900).";

const OFF: &str =
    "desktop no esta disponible: el modo uso del ordenador esta apagado (/escritorio lo enciende)";
const OWNED: [&str; 2] = ["session", "mcp"];
const OBSERVE: [&str; 17] = [
    "snapshot",
    "find",
    "get",
    "is",
    "screenshot",
    "list-surfaces",
    "list-apps",
    "list-windows",
    "list-displays",
    "list-notifications",
    "clipboard-get",
    "wait",
    "status",
    "permissions",
    "version",
    "skills",
    "trace",
];

fn home() -> PathBuf {
    PathBuf::from(
        env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .unwrap_or_default(),
    )
}

pub fn flag_path(key: &str) -> PathBuf {
    home().join(".jarvis").join(format!("desktop-{key}.flag"))
}

pub fn enabled(key: &str) -> bool {
    flag_path(key).exists()
}

pub fn set_enabled(key: &str, on: bool) -> bool {
    let p = flag_path(key);
    if !on {
        return fs::remove_file(&p).is_ok() || !p.exists();
    }
    if p.exists() {
        return true;
    }
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    fs::write(&p, "").is_ok()
}

fn session(key: &str) -> Option<String> {
    fs::read_to_string(flag_path(key))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn defs() -> Vec<Value> {
    if !crate::codemode::key_from_env().is_some_and(|k| enabled(&k)) {
        return Vec::new();
    }
    vec![
        json!({ "name": "desktop", "description": DESC, "inputSchema": { "type": "object", "properties": {
        "args": { "type": "array", "items": { "type": "string" }, "description": "agent-desktop command and its flags, command first" },
        "headed": { "type": "boolean", "description": "global --headed: physical input, only when the user allowed it" },
        "stdin": { "type": "string", "description": "text piped to the command (with --stdin in args)" },
        "timeout": { "type": "integer" }
    }, "required": ["args"] } }),
    ]
}

pub fn observes(a: &Value) -> bool {
    let Some(w) = a["args"].as_array() else {
        return false;
    };
    w.first()
        .and_then(Value::as_str)
        .is_some_and(|v| OBSERVE.contains(&v))
        || w.iter()
            .any(|x| x.as_str().is_some_and(|s| s == "--help" || s == "-h"))
}

pub fn run(a: &Value) -> Result<String, String> {
    let key = crate::codemode::key_from_env()
        .filter(|k| enabled(k))
        .ok_or_else(|| OFF.to_string())?;
    let words = words(a)?;
    let (bin, installed) = bin()?;
    let (id, opened) = ensure(&key, &bin)?;
    let mut cmd = Command::new(&bin);
    cmd.arg("--session").arg(&id);
    if a["headed"].as_bool().unwrap_or(false) {
        cmd.arg("--headed");
    }
    cmd.args(&words);
    let secs = a["timeout"].as_u64().unwrap_or(120).min(900);
    let (out, code, to) =
        crate::mcp::run_feed(cmd, Duration::from_secs(secs), a["stdin"].as_str())?;
    let note = if installed {
        format!("[agent-desktop {VERSION} instalado con npm]\n")
    } else {
        String::new()
    };
    let text = format!("{note}{opened}{}", out.trim_end());
    match (to, code) {
        (true, _) => Err(format!("{text}\n[timeout tras {secs} s]")),
        (false, Some(0)) => Ok(text),
        _ => Err(text),
    }
}

pub fn close(key: &str) -> Result<(), String> {
    let Some(id) = session(key) else {
        return Ok(());
    };
    let found = locate().ok_or("no encuentro agent-desktop para cerrar su sesion")?;
    end(
        &runnable(found, &home().join(".jarvis").join("agent-desktop"))?,
        &id,
    )
}

fn words(a: &Value) -> Result<Vec<String>, String> {
    let words: Vec<String> = a["args"]
        .as_array()
        .map(|v| {
            v.iter()
                .map(|w| w.as_str().map_or_else(|| w.to_string(), str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let Some(verb) = words.first() else {
        return Err("args necesita el comando de agent-desktop y sus opciones, por ejemplo [\"snapshot\",\"-i\",\"--compact\"]".to_string());
    };
    if verb.starts_with('-') {
        return Err(format!("args empieza por el comando, no por {verb}: las opciones van detras, y --headed se pide con headed:true"));
    }
    if OWNED.contains(&verb.as_str())
        || words
            .iter()
            .any(|w| w == "--session" || w.starts_with("--session="))
    {
        return Err("Real lleva la sesion de agent-desktop y su cursor azul: no pases session, mcp ni --session".to_string());
    }
    Ok(words)
}

fn bin() -> Result<(PathBuf, bool), String> {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    if let Some(p) = BIN.get() {
        return Ok((p.clone(), false));
    }
    let (p, installed) = match locate() {
        Some(p) => (p, false),
        None => {
            npm(&["install", "-g", &format!("agent-desktop@{VERSION}")], 600).map_err(|e| {
                format!(
                    "agent-desktop no esta instalado y npm no pudo instalarlo: {}",
                    e.trim()
                )
            })?;
            let p = locate().ok_or("npm instalo agent-desktop pero no encuentro su binario")?;
            (p, true)
        }
    };
    let p = runnable(p, &home().join(".jarvis").join("agent-desktop"))?;
    Ok((BIN.get_or_init(|| p).clone(), installed))
}

fn runnable(found: PathBuf, dir: &Path) -> Result<PathBuf, String> {
    if found
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("agent-desktop"))
    {
        return Ok(found);
    }
    let copy = dir.join(if cfg!(windows) {
        "agent-desktop.exe"
    } else {
        "agent-desktop"
    });
    let same = match (fs::metadata(&found), fs::metadata(&copy)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() == b.modified().ok(),
        _ => false,
    };
    if same {
        return Ok(copy);
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    match fs::copy(&found, &copy) {
        Ok(_) => Ok(copy),
        Err(_) if copy.is_file() => Ok(copy),
        Err(e) => Err(format!(
            "no pude copiar agent-desktop a {}: {e}",
            copy.display()
        )),
    }
}

fn locate() -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "agent-desktop.exe"
    } else {
        "agent-desktop"
    };
    if let Some(p) = env::var_os("PATH").and_then(|v| {
        env::split_paths(&v)
            .map(|d| d.join(exe))
            .find(|p| p.is_file())
    }) {
        return Some(p);
    }
    let inside = |root: PathBuf| {
        Some(root.join("agent-desktop").join("bin").join(native())).filter(|p| p.is_file())
    };
    env::var_os("APPDATA")
        .and_then(|d| inside(PathBuf::from(d).join("npm").join("node_modules")))
        .or_else(|| {
            npm(&["root", "-g"], 30).ok().and_then(|out| {
                out.lines()
                    .map(|l| PathBuf::from(l.trim()))
                    .find(|p| p.is_dir())
                    .and_then(inside)
            })
        })
}

fn native() -> String {
    if !cfg!(windows) {
        return "agent-desktop".to_string();
    }
    let arch = if env::consts::ARCH == "aarch64" {
        "arm64"
    } else {
        "x64"
    };
    format!("agent-desktop-win32-{arch}.exe")
}

fn npm(args: &[&str], secs: u64) -> Result<String, String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "npm"]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = Command::new("npm");
    cmd.args(args);
    let (out, code, to) = crate::mcp::run_feed(cmd, Duration::from_secs(secs), None)?;
    if code == Some(0) && !to {
        Ok(out)
    } else {
        Err(out)
    }
}

fn ensure(key: &str, bin: &Path) -> Result<(String, String), String> {
    let lock = home().join(".jarvis").join(format!("desktop-{key}.lock"));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(100) {
        if let Some(id) = session(key) {
            return Ok((id, String::new()));
        }
        if fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
            .is_ok()
        {
            let opened = match session(key) {
                Some(id) => Ok((id, String::new())),
                None => open(key, bin),
            };
            let _ = fs::remove_file(&lock);
            return opened;
        }
        if stale(&lock) {
            let _ = fs::remove_file(&lock);
        }
        thread::sleep(Duration::from_millis(150));
    }
    Err("otra llamada a desktop sigue abriendo la sesion de agent-desktop".to_string())
}

fn stale(lock: &Path) -> bool {
    fs::metadata(lock)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > Duration::from_secs(90))
}

fn open(key: &str, bin: &Path) -> Result<(String, String), String> {
    let mut cmd = Command::new(bin);
    cmd.args(["session", "start", "--no-trace", "--name"])
        .arg(format!("real-{key}"));
    let (out, code, _) = crate::mcp::run_feed(cmd, Duration::from_secs(30), None)?;
    let id = envelope(&out)["data"]["session_id"]
        .as_str()
        .filter(|_| code == Some(0))
        .map(str::to_string)
        .ok_or_else(|| format!("agent-desktop no abrio la sesion: {}", out.trim()))?;
    let stored = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(flag_path(key))
        .and_then(|mut f| std::io::Write::write_all(&mut f, id.as_bytes()));
    if let Err(e) = stored {
        return Err(match end(bin, &id) {
            Ok(()) => format!("{OFF} ({e})"),
            Err(more) => format!("{OFF} ({e}); {more}"),
        });
    }
    let mut cmd = Command::new(bin);
    cmd.arg("--session")
        .arg(&id)
        .args(["cursor-overlay", "enable"]);
    let (out, _, _) = crate::mcp::run_feed(cmd, Duration::from_secs(30), None)?;
    let shown = envelope(&out);
    let cursor = if shown["data"]["rendered"].as_bool() == Some(true) {
        "cursor azul dibujado".to_string()
    } else {
        format!(
            "cursor azul sin dibujar: {}",
            shown["error"]["message"]
                .as_str()
                .unwrap_or("el renderizador no respondio")
        )
    };
    let note = format!("[agent-desktop {id}: sesion abierta, {cursor}]\n");
    Ok((id, note))
}

fn end(bin: &Path, id: &str) -> Result<(), String> {
    let mut off = Command::new(bin);
    off.arg("--session")
        .arg(id)
        .args(["cursor-overlay", "disable"]);
    let mut seal = Command::new(bin);
    seal.args(["session", "end", id]);
    let fails: Vec<String> = [off, seal]
        .into_iter()
        .filter_map(
            |cmd| match crate::mcp::run_feed(cmd, Duration::from_secs(15), None) {
                Ok((_, Some(0), false)) => None,
                Ok((out, _, _)) => Some(out.trim().to_string()),
                Err(e) => Some(e),
            },
        )
        .collect();
    if fails.is_empty() {
        Ok(())
    } else {
        Err(fails.join("; "))
    }
}

fn envelope(out: &str) -> Value {
    out.lines()
        .find_map(|l| {
            serde_json::from_str::<Value>(l.trim())
                .ok()
                .filter(Value::is_object)
        })
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_lleva_el_comando_primero_y_sin_sesion_propia() {
        assert_eq!(
            words(&json!({ "args": ["snapshot", "--app", "notepad.exe", "-i"] })),
            Ok(vec![
                "snapshot".to_string(),
                "--app".to_string(),
                "notepad.exe".to_string(),
                "-i".to_string()
            ])
        );
        assert_eq!(
            words(&json!({ "args": ["click", "@s1:e2", "--timeout-ms", 8000] })).unwrap()[3],
            "8000"
        );
        for bad in [
            json!({}),
            json!({ "args": [] }),
            json!({ "args": ["--headed", "click", "@s1:e2"] }),
            json!({ "args": ["session", "end", "run-1-2-0"] }),
            json!({ "args": ["mcp"] }),
            json!({ "args": ["snapshot", "--session", "otra"] }),
            json!({ "args": ["snapshot", "--session=otra"] }),
        ] {
            assert!(words(&bad).is_err(), "{bad} deberia rechazarse");
        }
    }

    #[test]
    fn observar_no_pide_plan_y_actuar_si() {
        for look in [
            json!({ "args": ["snapshot", "-i"] }),
            json!({ "args": ["skills", "get", "desktop"] }),
            json!({ "args": ["click", "--help"] }),
            json!({ "args": ["list-apps"] }),
        ] {
            assert!(observes(&look), "{look} solo observa");
        }
        for act in [
            json!({ "args": ["click", "@s1:e2"] }),
            json!({ "args": ["set-value", "@s1:e2", "hola"] }),
            json!({ "args": ["launch", "notepad"] }),
            json!({}),
        ] {
            assert!(!observes(&act), "{act} actua sobre el escritorio");
        }
    }

    #[test]
    fn el_sobre_json_se_lee_aunque_haya_avisos() {
        let out =
            "npm warn algo\n{\"ok\":true,\"data\":{\"session_id\":\"run-1-2-0\"}}\n\n[exit 0]";
        assert_eq!(envelope(out)["data"]["session_id"], "run-1-2-0");
        assert!(envelope("sin json").is_null());
    }

    #[test]
    fn el_binario_de_npm_se_copia_con_el_nombre_que_pide_el_cursor() {
        let root = env::temp_dir().join(format!("real-desktop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let npm = root.join("npm");
        fs::create_dir_all(&npm).unwrap();
        let plain = npm.join("agent-desktop.exe");
        fs::write(&plain, "bin").unwrap();
        assert_eq!(runnable(plain.clone(), &root.join("copia")), Ok(plain));
        let suffixed = npm.join("agent-desktop-win32-x64.exe");
        fs::write(&suffixed, "v1").unwrap();
        let copy = runnable(suffixed.clone(), &root.join("copia")).unwrap();
        assert_eq!(copy.file_stem().unwrap(), "agent-desktop");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "v1");
        fs::write(&suffixed, "v2 mas largo").unwrap();
        assert_eq!(runnable(suffixed, &root.join("copia")), Ok(copy.clone()));
        assert_eq!(
            fs::read_to_string(&copy).unwrap(),
            "v2 mas largo",
            "una version nueva de npm se vuelve a copiar"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn la_marca_guarda_la_sesion_y_se_borra() {
        let key = format!("prueba-desktop-{}", std::process::id());
        let _ = fs::remove_file(flag_path(&key));
        assert!(!enabled(&key));
        assert!(set_enabled(&key, true));
        assert!(enabled(&key));
        assert_eq!(session(&key), None);
        fs::write(flag_path(&key), "run-9-9-0\n").unwrap();
        assert!(
            set_enabled(&key, true),
            "encender otra vez conserva la sesion"
        );
        assert_eq!(session(&key).as_deref(), Some("run-9-9-0"));
        assert!(set_enabled(&key, false));
        assert!(!enabled(&key));
        assert!(set_enabled(&key, false), "apagar dos veces no es un error");
        assert_eq!(close(&key), Ok(()), "sin sesion no hay nada que cerrar");
    }
}
