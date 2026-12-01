// Comandos en segundo plano: bash con background:true los lanza y la herramienta job los consulta o los mata.
// El estado vive en archivos (carpeta temporal jarvis-jobs), asi que sirve entre procesos y sesiones.
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join("jarvis-jobs");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn def() -> Value {
    json!({
        "name": "job",
        "description": "Manage commands started with bash and background:true. action: list, output (needs id; tail = last N lines, default 60) or kill (needs id).",
        "inputSchema": {
            "type": "object",
            "properties": { "action": { "type": "string", "enum": ["list", "output", "kill"] }, "id": { "type": "string" }, "tail": { "type": "integer" } },
            "required": ["action"]
        }
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn alive(pid: u32) -> bool {
    let ps = pid.to_string();
    #[cfg(windows)]
    {
        let f = format!("PID eq {ps}");
        let mut c = Command::new("tasklist");
        c.args(["/FI", f.as_str(), "/NH", "/FO", "CSV"]);
        c.creation_flags(0x0800_0000);
        match c.output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&format!("\"{ps}\"")),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        Command::new("kill")
            .args(["-0", ps.as_str()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

fn meta(id: &str) -> Option<Value> {
    let t = fs::read_to_string(dir().join(format!("{id}.json"))).ok()?;
    serde_json::from_str(&t).ok()
}

fn log_text(id: &str) -> String {
    fs::read(dir().join(format!("{id}.log")))
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default()
}

fn exit_of(log: &str) -> Option<String> {
    log.lines().rev().find_map(|l| {
        l.trim()
            .strip_prefix("[exit ")
            .and_then(|r| r.strip_suffix(']'))
            .map(String::from)
    })
}

fn state(id: &str, m: &Value) -> String {
    if let Some(c) = exit_of(&log_text(id)) {
        return format!("termino (exit {c})");
    }
    let pid = m["pid"].as_u64().unwrap_or(0) as u32;
    if pid > 0 && alive(pid) {
        "corriendo".to_string()
    } else {
        "termino (sin codigo)".to_string()
    }
}

fn kill_pid(pid: u64) -> String {
    let ps = pid.to_string();
    #[cfg(windows)]
    let mut c = {
        let mut x = Command::new("taskkill");
        x.args(["/PID", ps.as_str(), "/T", "/F"]);
        x.creation_flags(0x0800_0000);
        x
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut x = Command::new("kill");
        x.args(["-9", ps.as_str()]);
        x
    };
    match c.output() {
        Ok(o) => format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
        .trim()
        .to_string(),
        Err(e) => e.to_string(),
    }
}

pub fn start(a: &Value) -> Result<String, String> {
    let c = a["command"].as_str().ok_or("falta 'command'")?;
    let mut id = format!("j{}", now_ms() % 1_000_000);
    while dir().join(format!("{id}.json")).exists() {
        id.push('x');
    }
    let f = fs::File::create(dir().join(format!("{id}.log"))).map_err(|e| e.to_string())?;
    let f2 = f.try_clone().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let mut cmd = {
        let mut x = Command::new("cmd");
        x.arg("/C").raw_arg(format!(
            "\"chcp 65001>nul & {c} & call echo [exit %^errorlevel%]\""
        ));
        x
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut x = Command::new("sh");
        x.arg("-c").arg(format!("{c}\necho \"[exit $?]\""));
        x
    };
    let cwd = a["cwd"].as_str().map(String::from).unwrap_or_else(|| {
        std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    });
    cmd.current_dir(&cwd);
    crate::mcp::with_bin_path(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(f))
        .stderr(Stdio::from(f2));
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000 | 0x0000_0200);
    // El trabajo no debe heredar las tuberias del servidor MCP: si las hereda, quien lee la salida
    // del servidor no ve el cierre hasta que el trabajo termine.
    #[cfg(windows)]
    let saved = hinh::lock();
    let spawned = cmd.spawn();
    #[cfg(windows)]
    hinh::restore(&saved);
    let child = spawned.map_err(|e| e.to_string())?;
    let pid = child.id();
    let m = json!({ "id": id, "command": c, "pid": pid, "cwd": cwd, "started": now_ms() });
    fs::write(
        dir().join(format!("{id}.json")),
        serde_json::to_string_pretty(&m).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    Ok(format!("segundo plano: id {id} (pid {pid}). Lee la salida con job output {id}; termina con job kill {id}."))
}

pub fn run(a: &Value) -> Result<String, String> {
    let act = a["action"].as_str().unwrap_or("list");
    if act == "list" {
        let mut ids: Vec<String> = fs::read_dir(dir())
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        let r = n.strip_suffix(".json").map(String::from);
                        r
                    })
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();
        ids.sort();
        let skip = ids.len().saturating_sub(20);
        let mut out: Vec<String> = Vec::new();
        for id in ids.iter().skip(skip) {
            if let Some(m) = meta(id) {
                let cmd: String = m["command"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(70)
                    .collect();
                out.push(format!("{id}  {}  {cmd}", state(id, &m)));
            }
        }
        return Ok(if out.is_empty() {
            "sin trabajos en segundo plano".to_string()
        } else {
            out.join("\n")
        });
    }
    let id = a["id"].as_str().ok_or("falta 'id'")?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("id invalido".to_string());
    }
    let m = meta(id).ok_or_else(|| format!("no existe el trabajo {id}"))?;
    match act {
        "output" => {
            let tail = a["tail"].as_u64().unwrap_or(60) as usize;
            let log = log_text(id);
            let lines: Vec<&str> = log.lines().collect();
            let from = lines.len().saturating_sub(tail);
            Ok(format!(
                "[{id}: {}]\n{}",
                state(id, &m),
                lines[from..].join("\n")
            ))
        }
        "kill" => {
            let before = state(id, &m);
            if !before.starts_with("corriendo") {
                return Ok(format!("{id} ya estaba terminado: {before}"));
            }
            let r = kill_pid(m["pid"].as_u64().unwrap_or(0));
            Ok(format!("{id} terminado a la fuerza. {r}"))
        }
        o => Err(format!("accion desconocida: {o}")),
    }
}

#[cfg(windows)]
pub(crate) mod hinh {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n: u32) -> isize;
        fn GetHandleInformation(h: isize, flags: *mut u32) -> i32;
        fn SetHandleInformation(h: isize, mask: u32, flags: u32) -> i32;
    }

    const INHERIT: u32 = 1;

    // Quita la herencia a stdin, stdout y stderr del proceso; devuelve los que tenian herencia.
    pub fn lock() -> Vec<isize> {
        let mut saved = Vec::new();
        for n in [-10i32 as u32, -11i32 as u32, -12i32 as u32] {
            unsafe {
                let h = GetStdHandle(n);
                if h == 0 || h == -1 {
                    continue;
                }
                let mut fl: u32 = 0;
                if GetHandleInformation(h, &mut fl) != 0 && fl & INHERIT != 0 {
                    SetHandleInformation(h, INHERIT, 0);
                    saved.push(h);
                }
            }
        }
        saved
    }

    pub fn restore(saved: &[isize]) {
        for &h in saved {
            unsafe {
                SetHandleInformation(h, INHERIT, INHERIT);
            }
        }
    }
}
