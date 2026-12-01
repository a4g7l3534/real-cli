use crate::mcp;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const PORT: u16 = 7420;
const LOCKED: [&str; 3] = [".git", ".jarvis", ".kiro"];
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_HEAD: u64 = 64 * 1024;
const MAX_BODY: usize = 32 * 1024 * 1024;
const MAX_CONNS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_DEADLINE: Duration = Duration::from_secs(60);
const MAX_PATTERN: usize = 1000;
const RULES: &str = "compartir.md";
const RUN_TIMEOUT: u64 = 900;
const BASE_INSTR: &str = "These tools work on a project shared from another person's computer. Paths are relative to the project root. .git, .jarvis and .kiro are not shared, and compartir.md (the owner rules) cannot be edited from here.";

static CONNS: AtomicUsize = AtomicUsize::new(0);
static WRITES: Mutex<()> = Mutex::new(());

type Tool = fn(&Value) -> Result<String, String>;

struct Share {
    root: PathBuf,
    token: String,
    allow: Vec<String>,
    instructions: String,
}

struct Head {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        CONNS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn cli_entry() -> Option<ExitCode> {
    let args: Vec<String> = env::args().skip(1).collect();
    if !matches!(
        args.first().map(String::as_str),
        Some("compartir" | "share")
    ) {
        return None;
    }
    let mut dir: Option<PathBuf> = None;
    let mut port = PORT;
    let mut host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--puerto" | "--port" => match rest.next().and_then(|p| p.parse().ok()) {
                Some(p) => port = p,
                None => return Some(fail("--puerto necesita un numero entre 0 y 65535")),
            },
            "--host" => match rest.next().and_then(|h| h.parse().ok()) {
                Some(h) => host = h,
                None => return Some(fail("--host necesita una IP, por ejemplo 0.0.0.0")),
            },
            _ if dir.is_none() && !a.starts_with('-') => {
                if !Path::new(a).is_dir() {
                    return Some(fail(&format!("{a}: no es una carpeta")));
                }
                dir = Some(PathBuf::from(a));
            }
            _ => return Some(fail(&format!("opcion no reconocida: {a}"))),
        }
    }
    let dir = dir.unwrap_or_else(|| PathBuf::from("."));
    Some(match start(&dir, SocketAddr::new(host, port)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    })
}

fn fail(e: &str) -> ExitCode {
    eprintln!("error: {e}");
    ExitCode::FAILURE
}

fn start(dir: &Path, addr: SocketAddr) -> Result<(), String> {
    env::set_current_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let root = fs::canonicalize(".").map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(addr).map_err(|e| format!("no pude abrir {addr}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let existed = ensure_rules(&root);
    let (prose, allow) = load_rules(&root);
    let mut instructions = BASE_INSTR.to_string();
    instructions.push_str(if allow.is_empty() {
        " There is no shell here: nothing can be run or built."
    } else {
        " You may run only the exact commands the owner allows, with the run tool."
    });
    if !prose.is_empty() {
        instructions.push_str("\n\nProject rules from the owner:\n");
        instructions.push_str(&prose);
    }
    let share = Arc::new(Share {
        root,
        token: token()?,
        allow,
        instructions,
    });
    banner(&share, addr, existed);
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let full = CONNS.fetch_add(1, Ordering::SeqCst) >= MAX_CONNS;
        let slot = Slot;
        if full {
            continue;
        }
        let share = share.clone();
        thread::spawn(move || {
            let _slot = slot;
            serve(stream, &share);
        });
    }
    Ok(())
}

fn token() -> Result<String, String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("no pude generar el token: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn banner(share: &Share, addr: SocketAddr, existed: bool) {
    let ip = if addr.ip().is_unspecified() {
        lan_ip().unwrap_or(addr.ip())
    } else {
        addr.ip()
    };
    let base = SocketAddr::new(ip, addr.port());
    let url = format!("http://{base}/mcp");
    let auth = format!("Bearer {}", share.token);
    let name: String = share
        .root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    println!(
        "Compartiendo {}",
        share.root.display().to_string().trim_start_matches(r"\\?\")
    );
    println!("  url:    {url}");
    println!("  token:  {}", share.token);
    if share.allow.is_empty() {
        println!("  herramientas: read, write, edit, list, glob y grep; sin ejecutar nada, y .git, .jarvis y .kiro quedan fuera");
    } else {
        println!(
            "  herramientas: read, write, edit, list, glob, grep y run ({} comando(s)); corren en TU maquina, y .git, .jarvis y .kiro quedan fuera",
            share.allow.len()
        );
    }
    if existed {
        println!(
            "  reglas: {} ({} comando(s) permitido(s) con run)",
            RULES,
            share.allow.len()
        );
    } else {
        println!(
            "  reglas: cree {}; vacio por ahora (nadie ejecuta). Descomenta comandos en su bloque y reinicia para permitir run.",
            RULES
        );
    }
    println!();
    println!("Cada persona lo agrega a su IA:");
    println!("  Claude Code:  claude mcp add --transport http {name} {url} --header \"Authorization: {auth}\"");
    println!("  Real (.jarvis/mcp.json) o Cursor (.cursor/mcp.json), dentro de \"mcpServers\":");
    println!(
        "    \"{name}\": {}",
        json!({ "url": url, "headers": { "Authorization": auth } })
    );
    println!();
    if !share.allow.is_empty() {
        println!("Aviso: run ejecuta esos comandos en TU maquina, no en la del otro. Con edicion mas ejecucion, quien se conecta puede correr su codigo aqui: comparte solo con gente de confianza.");
    }
    println!("Desde fuera de tu red: cloudflared tunnel --url http://{base} y usa la https://...trycloudflare.com/mcp que imprime.");
    if !ip.is_loopback() {
        println!("Aviso: va por HTTP sin cifrar; cualquiera en tu red con el token entra. El tunel de cloudflared le pone HTTPS para abrirlo a internet.");
    }
    println!("Ctrl+C deja de compartir.");
}

fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    Some(s.local_addr().ok()?.ip())
}

fn serve(stream: TcpStream, share: &Share) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let done = Arc::new(AtomicBool::new(false));
    if let Ok(watched) = stream.try_clone() {
        let done = done.clone();
        thread::spawn(move || deadline(watched, &done));
    }
    let peer = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let (status, body) = exchange(&stream, share, &peer);
    send(&stream, status, body.as_ref());
    done.store(true, Ordering::SeqCst);
}

// Un byte cada pocos segundos mantendria el hilo y el slot ocupados sin disparar IO_TIMEOUT:
// este guardia cierra el socket pasado el plazo total y desbloquea la lectura o escritura.
fn deadline(watched: TcpStream, done: &AtomicBool) {
    let mut left = REQUEST_DEADLINE;
    while left > Duration::ZERO && !done.load(Ordering::SeqCst) {
        let step = left.min(Duration::from_millis(250));
        thread::sleep(step);
        left -= step;
    }
    if !done.load(Ordering::SeqCst) {
        let _ = watched.shutdown(Shutdown::Both);
    }
}

fn exchange(mut stream: &TcpStream, share: &Share, peer: &str) -> (u16, Option<Value>) {
    let mut r = BufReader::new(stream);
    let head = match read_head(&mut r) {
        Ok(h) => h,
        Err(code) => return (code, None),
    };
    if let Some(code) = refuse(&head, &share.token) {
        return (code, None);
    }
    let len = match head
        .headers
        .get("content-length")
        .map(|v| v.parse::<usize>())
    {
        Some(Ok(n)) if n <= MAX_BODY => n,
        Some(Ok(_)) => return (413, None),
        Some(Err(_)) => return (400, None),
        None => return (411, None),
    };
    if head
        .headers
        .get("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    let mut body = vec![0; len];
    if r.read_exact(&mut body).is_err() {
        return (400, None);
    }
    answer(share, &body, peer)
}

fn read_head(r: &mut impl BufRead) -> Result<Head, u16> {
    let mut lim = r.take(MAX_HEAD);
    let mut line = String::new();
    lim.read_line(&mut line).map_err(|_| 400u16)?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(400);
    };
    let mut head = Head {
        method: method.to_string(),
        path: target.split('?').next().unwrap_or_default().to_string(),
        headers: HashMap::new(),
    };
    loop {
        line.clear();
        if lim.read_line(&mut line).map_err(|_| 400u16)? == 0 {
            return Err(431);
        }
        let l = line.trim_end();
        if l.is_empty() {
            return Ok(head);
        }
        if let Some((k, v)) = l.split_once(':') {
            head.headers
                .insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
}

fn refuse(head: &Head, token: &str) -> Option<u16> {
    if head.headers.contains_key("origin") {
        return Some(403);
    }
    let auth = head.headers.get("authorization").map_or("", String::as_str);
    let given = match auth.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("bearer ") => &auth[7..],
        _ => "",
    };
    if !same(given.as_bytes(), token.as_bytes()) {
        return Some(401);
    }
    if head.path != "/mcp" {
        return Some(404);
    }
    if head.method != "POST" {
        return Some(405);
    }
    match head.headers.get("mcp-protocol-version") {
        Some(v) if !VERSIONS.contains(&v.as_str()) => Some(400),
        _ => None,
    }
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn answer(share: &Share, body: &[u8], peer: &str) -> (u16, Option<Value>) {
    let Ok(msg) = serde_json::from_slice::<Value>(body) else {
        return (400, Some(rpc_error(-32700, "el cuerpo no es JSON")));
    };
    let (Some(method), Some(id)) = (msg["method"].as_str(), msg.get("id")) else {
        return if msg.is_object() {
            (202, None)
        } else {
            (
                400,
                Some(rpc_error(-32600, "se espera un solo mensaje JSON-RPC")),
            )
        };
    };
    let reply = match method {
        "initialize" => mcp::ok(
            id,
            json!({ "protocolVersion": version(msg["params"]["protocolVersion"].as_str()), "capabilities": { "tools": {} }, "serverInfo": { "name": "real-compartir", "version": env!("CARGO_PKG_VERSION") }, "instructions": share.instructions }),
        ),
        "ping" => mcp::ok(id, json!({})),
        "tools/list" => mcp::ok(id, json!({ "tools": defs(share) })),
        "tools/call" => mcp::ok(id, call(share, &msg["params"], peer)),
        _ => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("metodo no soportado: {method}") } })
        }
    };
    (200, Some(reply))
}

fn rpc_error(code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "error": { "code": code, "message": message } })
}

fn version(asked: Option<&str>) -> &str {
    asked
        .filter(|v| VERSIONS.contains(v))
        .unwrap_or(VERSIONS[0])
}

fn tool(name: &str) -> Option<Tool> {
    Some(match name {
        "read" => mcp::t_read0,
        "write" => mcp::t_write0,
        "edit" => mcp::t_edit0,
        "list" => mcp::t_list,
        "glob" => mcp::t_glob,
        "grep" => mcp::t_grep,
        _ => return None,
    })
}

fn defs(share: &Share) -> Vec<Value> {
    let mut defs: Vec<Value> = mcp::all_defs()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| tool(d["name"].as_str().unwrap_or("")).is_some())
        .cloned()
        .collect();
    if !share.allow.is_empty() {
        defs.push(run_def(&share.allow));
    }
    defs
}

fn call(share: &Share, p: &Value, peer: &str) -> Value {
    let name = p["name"].as_str().unwrap_or("");
    let mut args = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let r = run(share, name, &mut args);
    let what = match &r {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("error: {}", e.lines().next().unwrap_or("")),
    };
    let field = args["path"]
        .as_str()
        .or_else(|| args["command"].as_str())
        .unwrap_or("");
    log(peer, name, field, &what);
    match r {
        Ok(s) => {
            json!({ "content": [{ "type": "text", "text": mcp::trunc(s) }], "isError": false })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

fn log(peer: &str, name: &str, path: &str, what: &str) {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(200)
            .collect()
    };
    let _ = writeln!(
        io::stdout(),
        "{peer}  {}  {}  {}",
        clean(name),
        clean(path),
        clean(what)
    );
}

fn run(share: &Share, name: &str, a: &mut Value) -> Result<String, String> {
    if name == "run" {
        return t_run(share, a);
    }
    let f = tool(name).ok_or_else(|| {
        format!("{name} no esta disponible en un proyecto compartido: solo read, write, edit, list, glob, grep y run")
    })?;
    let Some(o) = a.as_object_mut() else {
        return Err("arguments tiene que ser un objeto".to_string());
    };
    for key in ["pattern", "glob"] {
        if o.get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() > MAX_PATTERN)
        {
            return Err(format!("{key} pasa de {MAX_PATTERN} caracteres"));
        }
    }
    let writes = matches!(name, "write" | "edit");
    if let Some(p) = o.get("path").and_then(Value::as_str) {
        let rel = inside(&share.root, p)?;
        if writes && rel.as_path() == Path::new(RULES) {
            return Err(format!(
                "{RULES} define las reglas y no se edita desde aqui"
            ));
        }
        if locked(&rel) {
            return Err(format!("{p}: .git, .jarvis y .kiro no se comparten"));
        }
        o.insert(
            "path".to_string(),
            json!(rel.to_string_lossy().replace('\\', "/")),
        );
    }
    let _turn = writes.then(|| WRITES.lock().unwrap_or_else(|e| e.into_inner()));
    f(a).map(|out| redact(name, &out))
}

// glob y grep recorren el arbol enteros; sin esto, grep devolveria el contenido de .jarvis/mcp.json.
fn redact(name: &str, out: &str) -> String {
    if !matches!(name, "glob" | "grep") {
        return out.to_string();
    }
    let kept: Vec<&str> = out
        .lines()
        .filter(|l| {
            let p = if name == "grep" {
                l.split(':').next().unwrap_or("")
            } else {
                l
            };
            !locked(Path::new(p))
        })
        .collect();
    if kept.is_empty() {
        "sin resultados".to_string()
    } else {
        kept.join("\n")
    }
}

const TEMPLATE: &str = r#"# Reglas del proyecto compartido

Lo que escribas aqui se le entrega a la IA de quien se conecta como instrucciones
del servidor (estilo del codigo, que puede tocar y que no, como probar).

Todo ocurre en la maquina del dueno: la IA remota lee, escribe y ejecuta aqui, nunca
en su propio equipo.

## Comandos permitidos

La IA remota solo puede ejecutar, tal cual y con la herramienta run, los comandos que
dejes SIN comentar dentro del bloque de abajo (uno por linea). Las lineas que empiezan
por # son comentarios. Dejalo todo comentado para no permitir ninguno.

```
# gradlew test
# java -jar build/libs/app.jar
```

Aviso: permitir ejecutar + permitir editar = pueden hacer correr su codigo en tu
maquina. Pon solo comandos de este proyecto y comparte solo con gente de confianza.
"#;

// Ejecuta en la maquina del dueno uno de los comandos que el md autoriza, nada mas.
fn t_run(share: &Share, a: &Value) -> Result<String, String> {
    let cmd = a["command"].as_str().unwrap_or("").trim();
    if cmd.is_empty() {
        return Err("falta 'command'".to_string());
    }
    if !share.allow.iter().any(|c| c == cmd) {
        let list = if share.allow.is_empty() {
            "ninguno".to_string()
        } else {
            share.allow.join(" | ")
        };
        return Err(format!(
            "ese comando no esta permitido. Permitidos ({list}). Pediste: {cmd}"
        ));
    }
    let _turn = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    mcp::t_bash(&json!({ "command": cmd, "timeout": RUN_TIMEOUT }))
}

fn run_def(allow: &[String]) -> Value {
    json!({
        "name": "run",
        "description": format!("Run one of the project allowed commands on the owner machine (to build or test) and return its output and exit code. It runs on the owner computer, not yours. Only these exact commands are allowed, nothing else: {}.", allow.join("; ")),
        "inputSchema": { "type": "object", "properties": { "command": { "type": "string", "description": "exactly one of the allowed commands" } }, "required": ["command"] }
    })
}

fn ensure_rules(root: &Path) -> bool {
    let p = root.join(RULES);
    if p.exists() {
        return true;
    }
    let _ = fs::write(&p, TEMPLATE);
    false
}

fn load_rules(root: &Path) -> (String, Vec<String>) {
    parse_rules(&fs::read_to_string(root.join(RULES)).unwrap_or_default())
}

// La prosa del md son las instrucciones para la IA remota; los comandos permitidos son las
// lineas sin comentar dentro de un bloque ```.
fn parse_rules(text: &str) -> (String, Vec<String>) {
    let mut prose = String::new();
    let mut allow: Vec<String> = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            let c = line.trim();
            if !c.is_empty() && !c.starts_with('#') && !allow.iter().any(|x| x == c) {
                allow.push(c.to_string());
            }
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    (prose.trim().to_string(), allow)
}

fn inside(root: &Path, p: &str) -> Result<PathBuf, String> {
    let outside = || format!("{p}: la ruta tiene que quedar dentro del proyecto compartido");
    let mut full = root.to_path_buf();
    for c in Path::new(p.trim_start_matches(['/', '\\'])).components() {
        match c {
            Component::CurDir => {}
            Component::Normal(n) if safe_component(&n.to_string_lossy()) => full.push(n),
            _ => return Err(outside()),
        }
    }
    let hit = full
        .ancestors()
        .find(|a| fs::symlink_metadata(a).is_ok())
        .unwrap_or(root);
    let base = fs::canonicalize(hit).map_err(|e| format!("{p}: {e}"))?;
    let Ok(within) = base.strip_prefix(root) else {
        return Err(outside());
    };
    let rel: PathBuf = within
        .components()
        .chain(full.strip_prefix(hit).unwrap_or(Path::new("")).components())
        .collect();
    Ok(if rel.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel
    })
}

fn locked(rel: &Path) -> bool {
    rel.components().any(|c| {
        let n = c.as_os_str().to_string_lossy();
        let n = n.trim_end_matches(['.', ' ']);
        LOCKED.iter().any(|l| n.eq_ignore_ascii_case(l))
    })
}

// Windows quita el punto o el espacio final de cada segmento y trata CON, NUL, COM1... como
// dispositivos: ambos sacarian la ruta de la raiz o abririan la consola del anfitrion.
fn safe_component(n: &str) -> bool {
    if n.contains(':') || n.ends_with('.') || n.ends_with(' ') {
        return false;
    }
    let base = n.split('.').next().unwrap_or(n).trim_end_matches(' ');
    let up = base.to_ascii_uppercase();
    let device = matches!(
        up.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (up.len() == 4
        && (up.starts_with("COM") || up.starts_with("LPT"))
        && up.as_bytes()[3].is_ascii_digit());
    !device
}

fn send(mut stream: &TcpStream, status: u16, body: Option<&Value>) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    };
    let text = body.map(Value::to_string).unwrap_or_default();
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        text.len()
    );
    if body.is_some() {
        out.push_str("Content-Type: application/json\r\n");
    }
    match status {
        401 => out.push_str("WWW-Authenticate: Bearer\r\n"),
        405 => out.push_str("Allow: POST\r\n"),
        _ => {}
    }
    out.push_str("\r\n");
    out.push_str(&text);
    if stream.write_all(out.as_bytes()).is_err() {
        return;
    }
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(DRAIN_TIMEOUT));
    let _ = io::copy(&mut stream.take(MAX_BODY as u64), &mut io::sink());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> Share {
        with_allow(Vec::new())
    }

    fn with_allow(allow: Vec<String>) -> Share {
        Share {
            root: fs::canonicalize(".").unwrap(),
            token: "abc".to_string(),
            allow,
            instructions: String::new(),
        }
    }

    fn head(method: &str, path: &str, headers: &[(&str, &str)]) -> Head {
        Head {
            method: method.to_string(),
            path: path.to_string(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn exchange_raw(request: &str) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = thread::spawn(move || serve(l.accept().unwrap().0, &here()));
        let mut c = TcpStream::connect(addr).unwrap();
        c.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        c.read_to_string(&mut raw).unwrap();
        drop(c);
        srv.join().unwrap();
        raw
    }

    fn post(token: &str, body: &str) -> String {
        format!(
            "POST /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn paths_resolve_inside_the_shared_root() {
        let root = here().root;
        let rel = |p: &str| {
            inside(&root, p)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        };
        assert_eq!(rel("/Cargo.toml"), "Cargo.toml");
        assert_eq!(rel("/src/main.rs"), "src/main.rs");
        assert_eq!(rel("./src/nueva/x.rs"), "src/nueva/x.rs");
        assert_eq!(rel(""), ".");
        for p in [
            "../fuera.txt",
            "src/../../fuera.txt",
            "C:\\Windows\\win.ini",
            "src/main.rs:oculto",
            "enlace./secreto.txt",
            "sub/fin /x.txt",
            "CON",
            "pre/NUL.txt",
            "COM1",
        ] {
            assert!(inside(&root, p).is_err(), "{p} deberia quedar fuera");
        }
    }

    #[test]
    fn config_dirs_are_not_shared() {
        for p in [
            ".jarvis/mcp.json",
            ".JARVIS./hooks.json",
            "sub/.git/hooks/pre-commit",
            ".kiro/hooks/x.json",
        ] {
            assert!(locked(Path::new(p)), "{p}");
        }
        assert!(!locked(Path::new("src/main.rs")));
        assert!(!locked(Path::new(".gitignore")));
        for name in ["read", "write"] {
            let err = run(
                &here(),
                name,
                &mut json!({ "path": ".jarvis/mcp.json", "content": "" }),
            )
            .unwrap_err();
            assert!(err.contains("no se comparten"), "{name}: {err}");
        }
        assert_eq!(
            redact("glob", "src/main.rs\n.jarvis/mcp.json\n.kiro/x"),
            "src/main.rs"
        );
        assert_eq!(
            redact("grep", ".jarvis/mcp.json:1: token=x\nsrc/main.rs:9: fn"),
            "src/main.rs:9: fn"
        );
        assert_eq!(
            redact("read", ".jarvis/mcp.json leido"),
            ".jarvis/mcp.json leido"
        );
    }

    #[test]
    fn only_file_tools_are_shared() {
        let names: Vec<Value> = defs(&here()).iter().map(|d| d["name"].clone()).collect();
        assert_eq!(names, ["read", "write", "edit", "list", "glob", "grep"]);
        let err = run(&here(), "bash", &mut json!({ "command": "echo hola" })).unwrap_err();
        assert!(err.contains("no esta disponible"), "{err}");
    }

    #[test]
    fn requests_need_post_to_mcp_with_the_token_and_no_origin() {
        let tok = [("authorization", "Bearer abc")];
        assert_eq!(refuse(&head("POST", "/mcp", &tok), "abc"), None);
        assert_eq!(
            refuse(
                &head("POST", "/mcp", &[("authorization", "bearer abc")]),
                "abc"
            ),
            None
        );
        assert_eq!(refuse(&head("POST", "/mcp", &[]), "abc"), Some(401));
        assert_eq!(
            refuse(
                &head("POST", "/mcp", &[("authorization", "Bearer abd")]),
                "abc"
            ),
            Some(401)
        );
        assert_eq!(
            refuse(
                &head("POST", "/mcp", &[tok[0], ("origin", "http://otro.test")]),
                "abc"
            ),
            Some(403)
        );
        assert_eq!(refuse(&head("GET", "/mcp", &tok), "abc"), Some(405));
        assert_eq!(refuse(&head("POST", "/otra", &tok), "abc"), Some(404));
        assert_eq!(
            refuse(
                &head(
                    "POST",
                    "/mcp",
                    &[tok[0], ("mcp-protocol-version", "1999-01-01")]
                ),
                "abc"
            ),
            Some(400)
        );
    }

    #[test]
    fn notifications_get_202_and_initialize_negotiates_the_version() {
        let s = here();
        let note = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert_eq!(answer(&s, note, "t").0, 202);
        let init = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
        let (code, r) = answer(&s, init, "t");
        assert_eq!(code, 200);
        assert_eq!(r.unwrap()["result"]["protocolVersion"], "2025-06-18");
        let old = br#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#;
        assert_eq!(
            answer(&s, old, "t").1.unwrap()["result"]["protocolVersion"],
            VERSIONS[0]
        );
        assert_eq!(answer(&s, b"[]", "t").0, 400);
        assert_eq!(answer(&s, b"{nope", "t").0, 400);
    }

    #[test]
    fn a_client_reads_a_file_over_http() {
        let body = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"read","arguments":{"path":"/Cargo.toml","limit":3}}}"#;
        let raw = exchange_raw(&post("abc", body));
        assert!(raw.starts_with("HTTP/1.1 200 OK\r\n"), "{raw}");
        let reply: Value = serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(reply["id"], 7);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("jarvis-code"), "{text}");
    }

    #[test]
    fn a_wrong_token_gets_401_even_with_an_unread_body() {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"ping","pad":"{}"}}"#,
            "x".repeat(200_000)
        );
        let raw = exchange_raw(&post("otro", &body));
        assert!(raw.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "{raw}");
        assert!(raw.contains("WWW-Authenticate: Bearer"), "{raw}");
    }

    #[test]
    fn rules_md_gives_prose_and_an_allowlist() {
        let md = "# Reglas\n\nNo toques src/gen.\n\n```\n# comentario\ngradlew test\n\njava -jar app.jar\n```\n\nGracias.";
        let (prose, allow) = parse_rules(md);
        assert!(prose.contains("No toques src/gen."));
        assert!(prose.contains("Gracias."));
        assert!(
            !prose.contains("gradlew"),
            "los comandos no van en la prosa: {prose}"
        );
        assert_eq!(allow, ["gradlew test", "java -jar app.jar"]);
        let (p2, a2) = parse_rules("solo texto, sin bloque");
        assert_eq!(p2, "solo texto, sin bloque");
        assert!(a2.is_empty());
    }

    #[test]
    fn run_only_executes_allowed_commands_on_this_machine() {
        let share = with_allow(vec!["echo prueba123".to_string()]);
        let out = run(&share, "run", &mut json!({ "command": "echo prueba123" })).unwrap();
        assert!(out.contains("prueba123"), "{out}");
        let err = run(&share, "run", &mut json!({ "command": "echo otra" })).unwrap_err();
        assert!(err.contains("no esta permitido"), "{err}");
        let err = run(&here(), "run", &mut json!({ "command": "echo x" })).unwrap_err();
        assert!(err.contains("ninguno"), "{err}");
    }

    #[test]
    fn run_tool_appears_only_when_commands_are_allowed() {
        assert!(!defs(&here()).iter().any(|d| d["name"] == "run"));
        let share = with_allow(vec!["gradlew test".to_string()]);
        let d = defs(&share);
        let run = d.iter().find(|d| d["name"] == "run").expect("run en defs");
        assert!(run["description"]
            .as_str()
            .unwrap()
            .contains("gradlew test"));
    }

    #[test]
    fn the_rules_file_cannot_be_edited_from_the_share() {
        for p in ["compartir.md", "./compartir.md"] {
            let err = run(&here(), "write", &mut json!({ "path": p, "content": "x" })).unwrap_err();
            assert!(err.contains("define las reglas"), "{p}: {err}");
        }
    }
}
