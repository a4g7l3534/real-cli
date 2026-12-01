// Cliente MCP para codemode: conecta con los servidores de .jarvis/mcp.json (stdio o URL) y sus
// herramientas se llaman desde los scripts igual que las de jarvis, con tools.<nombre>.
//
// El puente (`real --codemode-bridge`) es un proceso que dura lo que el script: mantiene las
// conexiones abiertas, atiende varias llamadas a la vez (Promise.all) y guarda el catalogo de
// herramientas en ~/.jarvis/codemode-catalog.json para que ALL_TOOLS/searchTools no arranquen
// todos los servidores en cada script.
use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const INIT_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const CACHE_TTL: u64 = 600;
const STORE_MAX: usize = 1_048_576;

// ---------- ciclo de vida de los servidores ----------

static PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn track(pid: u32) {
    if let Ok(mut g) = PIDS.lock() {
        g.push(pid);
    }
}

fn untrack(pid: u32) {
    if let Ok(mut g) = PIDS.lock() {
        g.retain(|p| *p != pid);
    }
}

pub(crate) fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.creation_flags(0x0800_0000);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Mata los servidores MCP que siguen vivos (al terminar el script o el puente).
pub fn kill_children() {
    let pids = PIDS
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    for pid in pids {
        kill_tree(pid);
    }
}

// ---------- cliente ----------

pub struct Client {
    pub name: String,
    pub tools: Vec<Value>,
    pub instructions: String,
    pub server_info: Value,
    conn: Conn,
    next: u64,
    protocol: String,
}

enum Conn {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        rx: Receiver<Value>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
        session: Option<String>,
    },
}

impl Client {
    pub fn connect(name: &str, cfg: &Value) -> Result<Client, String> {
        let conn = if let Some(url) = cfg["url"].as_str() {
            Conn::Http {
                url: url.to_string(),
                headers: cfg["headers"]
                    .as_object()
                    .map(|o| {
                        o.iter()
                            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
                session: None,
            }
        } else {
            let command = cfg["command"]
                .as_str()
                .ok_or_else(|| format!("{name}: falta command o url en mcp.json"))?;
            let args: Vec<String> = cfg["args"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let mut cmd = Command::new(command);
            cmd.args(&args);
            if let Some(o) = cfg["env"].as_object() {
                for (k, v) in o {
                    cmd.env(k, v.as_str().unwrap_or(""));
                }
            }
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("{name}: no pude arrancar {command}: {e}"))?;
            track(child.id());
            let stdin = child.stdin.take().ok_or("sin stdin")?;
            let stdout = child.stdout.take().ok_or("sin stdout")?;
            let (tx, rx) = channel();
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    // Los servidores suelen escribir avisos que no son JSON: se ignoran.
                    if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                }
            });
            Conn::Stdio { child, stdin, rx }
        };
        let mut c = Client {
            name: name.to_string(),
            tools: Vec::new(),
            instructions: String::new(),
            server_info: Value::Null,
            conn,
            next: 1,
            protocol: String::new(),
        };
        c.initialize()?;
        Ok(c)
    }

    fn initialize(&mut self) -> Result<(), String> {
        let res = self.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "real-codemode", "version": env!("CARGO_PKG_VERSION") }
            }),
            INIT_TIMEOUT,
        )?;
        if let Some(v) = res["protocolVersion"].as_str() {
            self.protocol = v.to_string();
        }
        if let Some(s) = res["instructions"].as_str() {
            self.instructions = s.to_string();
        }
        self.server_info = res["serverInfo"].clone();
        self.notify("notifications/initialized", json!({}))?;
        self.refresh_tools()?;
        Ok(())
    }

    fn refresh_tools(&mut self) -> Result<(), String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = self.request("tools/list", params, LIST_TIMEOUT)?;
            if let Some(a) = res["tools"].as_array() {
                tools.extend(a.iter().cloned());
            }
            cursor = res["nextCursor"].as_str().map(String::from);
            if cursor.is_none() || tools.len() > 1000 {
                break;
            }
        }
        self.tools = tools;
        Ok(())
    }

    pub fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<Value, String> {
        self.request(
            "tools/call",
            json!({ "name": tool, "arguments": args }),
            timeout,
        )
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let msg = match &mut self.conn {
            Conn::Stdio { stdin, rx, .. } => {
                let line = serde_json::to_string(&body).map_err(|e| e.to_string())?;
                writeln!(stdin, "{line}").map_err(|e| format!("{}: {e}", self.name))?;
                stdin.flush().map_err(|e| format!("{}: {e}", self.name))?;
                let deadline = Instant::now() + timeout;
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(format!(
                            "{}: sin respuesta a {method} en {} s",
                            self.name,
                            timeout.as_secs()
                        ));
                    }
                    match rx.recv_timeout(left) {
                        Ok(v) => {
                            if v["id"].as_u64() == Some(id) {
                                break v;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            return Err(format!(
                                "{}: sin respuesta a {method} en {} s",
                                self.name,
                                timeout.as_secs()
                            ))
                        }
                        Err(RecvTimeoutError::Disconnected) => {
                            return Err(format!("{}: el servidor cerró la conexión", self.name))
                        }
                    }
                }
            }
            Conn::Http {
                url,
                headers,
                session,
            } => {
                let mut hs = headers.clone();
                if method != "initialize" && !self.protocol.is_empty() {
                    hs.push(("MCP-Protocol-Version".to_string(), self.protocol.clone()));
                }
                let (status, rh, text) = http_post(url, &hs, session.as_deref(), &body, timeout)?;
                if let Some(s) = rh.get("mcp-session-id") {
                    *session = Some(s.clone());
                }
                if status == 202 || status == 204 {
                    return Ok(Value::Null);
                }
                if status >= 400 {
                    return Err(format!(
                        "{}: HTTP {status}: {}",
                        self.name,
                        text.chars().take(300).collect::<String>()
                    ));
                }
                rpc_message(&text, id)
                    .ok_or_else(|| format!("{}: respuesta MCP inválida", self.name))?
            }
        };
        if let Some(err) = msg.get("error") {
            let m = err["message"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| err.to_string());
            return Err(format!("{}: {m}", self.name));
        }
        Ok(msg["result"].clone())
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let body = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        match &mut self.conn {
            Conn::Stdio { stdin, .. } => {
                let line = serde_json::to_string(&body).map_err(|e| e.to_string())?;
                writeln!(stdin, "{line}").map_err(|e| format!("{}: {e}", self.name))?;
                stdin.flush().map_err(|e| format!("{}: {e}", self.name))
            }
            Conn::Http {
                url,
                headers,
                session,
            } => {
                let mut hs = headers.clone();
                if !self.protocol.is_empty() {
                    hs.push(("MCP-Protocol-Version".to_string(), self.protocol.clone()));
                }
                let (status, rh, text) =
                    http_post(url, &hs, session.as_deref(), &body, INIT_TIMEOUT)?;
                if let Some(s) = rh.get("mcp-session-id") {
                    *session = Some(s.clone());
                }
                if status >= 400 {
                    return Err(format!(
                        "{}: HTTP {status}: {}",
                        self.name,
                        text.chars().take(300).collect::<String>()
                    ));
                }
                Ok(())
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Conn::Stdio { child, .. } = &mut self.conn {
            let pid = child.id();
            untrack(pid);
            kill_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// ---------- HTTP (Streamable HTTP por curl) ----------

fn http_post(
    url: &str,
    headers: &[(String, String)],
    session: Option<&str>,
    body: &Value,
    timeout: Duration,
) -> Result<(u16, HashMap<String, String>, String), String> {
    let file = env::temp_dir().join(format!(
        "jarvis-mcp-{}-{}.json",
        std::process::id(),
        monotonic_id()
    ));
    fs::write(&file, serde_json::to_vec(body).map_err(|e| e.to_string())?)
        .map_err(|e| format!("no pude escribir la peticion MCP: {e}"))?;
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-i",
        "--max-time",
        &timeout.as_secs().max(1).to_string(),
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json, text/event-stream",
        "--data-binary",
        &format!("@{}", file.display()),
    ]);
    for (k, v) in headers {
        cmd.args(["-H", &format!("{k}: {v}")]);
    }
    if let Some(s) = session {
        cmd.args(["-H", &format!("Mcp-Session-Id: {s}")]);
    }
    cmd.arg(url);
    let res = curl_capture(cmd, timeout + Duration::from_secs(5));
    let _ = fs::remove_file(&file);
    let (out, err, code) = res?;
    if out.trim().is_empty() && code != Some(0) {
        return Err(format!(
            "curl fallo ({code:?}): {}",
            err.trim().chars().take(300).collect::<String>()
        ));
    }
    Ok(parse_http(&out))
}

fn curl_capture(
    mut cmd: Command,
    timeout: Duration,
) -> Result<(String, String, Option<i32>), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("no pude ejecutar curl: {e}"))?;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let err = Arc::new(Mutex::new(Vec::<u8>::new()));
    if let Some(o) = child.stdout.take() {
        pump(o, out.clone());
    }
    if let Some(e) = child.stderr.take() {
        pump(e, err.clone());
    }
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if start.elapsed() > timeout {
            kill_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };
    thread::sleep(Duration::from_millis(60));
    let o = out
        .lock()
        .map(|g| String::from_utf8_lossy(&g).to_string())
        .unwrap_or_default();
    let e = err
        .lock()
        .map(|g| String::from_utf8_lossy(&g).to_string())
        .unwrap_or_default();
    Ok((o, e, status.and_then(|st| st.code())))
}

fn pump<R: Read + Send + 'static>(mut r: R, buf: Arc<Mutex<Vec<u8>>>) {
    thread::spawn(move || {
        let mut b = [0u8; 8192];
        loop {
            match r.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut g) = buf.lock() {
                        g.extend_from_slice(&b[..n]);
                    }
                }
            }
        }
    });
}

fn parse_http(raw: &str) -> (u16, HashMap<String, String>, String) {
    let mut rest = raw.to_string();
    for _ in 0..3 {
        let (head, body) = split_http(&rest);
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let mut headers = HashMap::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                headers.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
        // 100 Continue: la respuesta de verdad viene detras.
        if status == 100 {
            rest = body;
            continue;
        }
        return (status, headers, body);
    }
    (0, HashMap::new(), rest)
}

fn split_http(raw: &str) -> (String, String) {
    if let Some(i) = raw.find("\r\n\r\n") {
        (raw[..i].to_string(), raw[i + 4..].to_string())
    } else if let Some(i) = raw.find("\n\n") {
        (raw[..i].to_string(), raw[i + 2..].to_string())
    } else {
        (raw.to_string(), String::new())
    }
}

/// Mensaje JSON-RPC con el id pedido, venga como JSON o como SSE (`data: {...}`).
fn rpc_message(text: &str, id: u64) -> Option<Value> {
    let t = text.trim_start();
    let is_sse = t.starts_with("event:")
        || t.starts_with("data:")
        || t.starts_with("id:")
        || t.contains("\ndata:");
    if is_sse {
        for line in t.lines() {
            if let Some(d) = line.trim_start().strip_prefix("data:") {
                if let Ok(v) = serde_json::from_str::<Value>(d.trim()) {
                    if v["id"].as_u64() == Some(id) {
                        return Some(v);
                    }
                }
            }
        }
        return None;
    }
    serde_json::from_str::<Value>(t).ok()
}

// ---------- nombres de herramientas ----------

/// Separa `mcp__servidor__herramienta` o `@servidor/herramienta` en (servidor, herramienta).
pub fn split_tool(id: &str) -> Option<(String, String)> {
    if let Some(rest) = id.strip_prefix("mcp__") {
        return rest
            .split_once("__")
            .map(|(s, t)| (s.to_string(), t.to_string()));
    }
    if let Some(rest) = id.strip_prefix('@') {
        return rest
            .split_once('/')
            .map(|(s, t)| (s.to_string(), t.to_string()));
    }
    None
}

/// Servidor de mcp.json cuyo nombre coincide con `name` (tambien con _ por - y sin distinguir mayusculas).
pub fn resolve_server(name: &str) -> Option<(String, Value)> {
    let cfg = crate::ext::mcp_cfg();
    let norm = |s: &str| s.to_lowercase().replace('_', "-");
    if let Some((n, c)) = cfg.iter().find(|(n, _)| n == name) {
        return Some((n.clone(), c.clone()));
    }
    let want = norm(name);
    cfg.iter()
        .find(|(n, _)| norm(n) == want)
        .map(|(n, c)| (n.clone(), c.clone()))
}

/// Texto que ve el script con el resultado de una herramienta MCP.
pub fn content_text(result: &Value) -> Result<String, String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(a) = result["content"].as_array() {
        for item in a {
            match item["type"].as_str() {
                Some("text") => parts.push(item["text"].as_str().unwrap_or("").to_string()),
                Some("image") => match save_image(item) {
                    Some(p) => parts.push(format!("[imagen guardada en {p}]")),
                    None => parts.push("[imagen]".to_string()),
                },
                Some("resource") => parts.push(item["resource"].to_string()),
                _ => parts.push(item.to_string()),
            }
        }
    }
    if let Some(sc) = result.get("structuredContent") {
        if !sc.is_null() && sc.as_object().map_or(false, |o| !o.is_empty()) {
            parts.push(sc.to_string());
        }
    }
    if parts.is_empty() && !result.is_null() {
        parts.push(result.to_string());
    }
    let text = parts.join("\n");
    if result["isError"].as_bool() == Some(true) {
        Err(text)
    } else {
        Ok(text)
    }
}

fn save_image(item: &Value) -> Option<String> {
    let mime = item["mimeType"].as_str().unwrap_or("image/png");
    let data = item["data"].as_str()?;
    let bytes = BASE64_STANDARD.decode(data).ok()?;
    let ext = match mime.split('/').nth(1).unwrap_or("png") {
        "jpeg" | "jpg" => "jpg",
        "svg+xml" => "svg",
        other => other,
    };
    let file = env::temp_dir().join(format!(
        "jarvis-codemode-img-{}-{}.{ext}",
        std::process::id(),
        monotonic_id()
    ));
    fs::write(&file, bytes).ok()?;
    Some(file.display().to_string())
}

// ---------- catalogo ----------

fn home() -> PathBuf {
    PathBuf::from(
        env::var("USERPROFILE")
            .or_else(|_| env::var("HOME"))
            .unwrap_or_default(),
    )
}

fn cache_path() -> PathBuf {
    home().join(".jarvis").join("codemode-catalog.json")
}

// El store vive fuera del proyecto: dentro de lo que el usuario versiona seria residuo de la sesion.
// Si un proyecto viejo tiene .jarvis/codemode-store.json se copia al nuevo hogar y se retira el viejo.
fn store_path() -> PathBuf {
    let p = crate::limpiar::estado("codemode-store.json");
    if !p.exists() {
        let viejo = env::current_dir()
            .unwrap_or_default()
            .join(".jarvis")
            .join("codemode-store.json");
        if let (Ok(t), Some(d)) = (fs::read_to_string(&viejo), p.parent()) {
            if fs::create_dir_all(d).is_ok()
                && fs::write(&p, &t).is_ok()
                && fs::read_to_string(&p).ok().as_deref() == Some(t.as_str())
            {
                let _ = fs::remove_file(&viejo);
                let _ = fs::remove_dir(viejo.parent().unwrap_or(&viejo));
            }
        }
    }
    p
}

fn cwd() -> String {
    env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn monotonic_id() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

// ---------- puente ----------

/// Proceso que atiende los scripts: lee peticiones NDJSON por stdin y responde por stdout.
pub fn bridge() {
    let b = Arc::new(Bridge::new());
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let b = b.clone();
        let out = out.clone();
        // Un hilo por peticion: Promise.all del script avanza en paralelo.
        thread::spawn(move || {
            let id = msg["id"].clone();
            let reply = match b.handle(&msg) {
                Ok(v) => json!({ "id": id, "ok": true, "value": v }),
                Err(e) => json!({ "id": id, "ok": false, "error": e }),
            };
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(o, "{reply}");
            let _ = o.flush();
        });
    }
    // El script termino: se matan los servidores y se sale sin esperar llamadas en vuelo.
    kill_children();
    crate::subagent::shutdown_owned();
    std::process::exit(0);
}

struct Bridge {
    servers: Mutex<HashMap<String, Arc<Mutex<Client>>>>,
    cfg: Vec<(String, Value)>,
    jarvis: Mutex<()>,
    store: Mutex<HashMap<String, Value>>,
}

impl Bridge {
    fn new() -> Bridge {
        let store = fs::read_to_string(store_path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.as_object().cloned())
            .map(|o| o.into_iter().collect())
            .unwrap_or_default();
        Bridge {
            servers: Mutex::new(HashMap::new()),
            cfg: crate::ext::mcp_cfg(),
            jarvis: Mutex::new(()),
            store: Mutex::new(store),
        }
    }

    fn handle(&self, msg: &Value) -> Result<Value, String> {
        match msg["op"].as_str().unwrap_or("") {
            "call" => {
                let tool = msg["tool"].as_str().unwrap_or("");
                let args = msg.get("args").cloned().unwrap_or_else(|| json!({}));
                self.call(tool, &args).map(Value::String)
            }
            "list" => Ok(self.catalog()),
            "store" => {
                let key = msg["key"].as_str().unwrap_or("").to_string();
                self.store_value(key, msg.get("value").cloned().unwrap_or(Value::Null))?;
                Ok(Value::Null)
            }
            "load" => Ok(self.load_value(msg["key"].as_str().unwrap_or(""))),
            other => Err(format!("operacion desconocida: {other}")),
        }
    }

    fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
        if let Some((server, name)) = split_tool(tool) {
            if server.eq_ignore_ascii_case("jarvis") {
                return self.jarvis_call(&name, args);
            }
            let client = self.client(&server)?;
            let mut c = client.lock().unwrap_or_else(|e| e.into_inner());
            let r = c.call(&name, args, CALL_TIMEOUT)?;
            content_text(&r)
        } else {
            self.jarvis_call(tool, args)
        }
    }

    fn jarvis_call(&self, tool: &str, args: &Value) -> Result<String, String> {
        // Las herramientas que comparten estado en disco van de una en una, como en el servidor MCP.
        // Las demas (subagentes, busquedas, comandos) no esperan: Promise.all las lanza de verdad a la vez.
        if crate::mcp::parallel_safe(tool) {
            return crate::mcp::run_tool(tool, args);
        }
        let _g = self.jarvis.lock().unwrap_or_else(|e| e.into_inner());
        crate::mcp::run_tool(tool, args)
    }

    fn client(&self, name: &str) -> Result<Arc<Mutex<Client>>, String> {
        let (real, cfg) = resolve_server(name)
            .ok_or_else(|| format!("servidor MCP desconocido: {name}. Revisa .jarvis/mcp.json"))?;
        let mut map = self.servers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get(&real) {
            return Ok(c.clone());
        }
        let c = Arc::new(Mutex::new(Client::connect(&real, &cfg)?));
        map.insert(real, c.clone());
        Ok(c)
    }

    fn catalog(&self) -> Value {
        if let Some(v) = fs::read_to_string(cache_path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        {
            if self.cache_ok(&v) {
                return v;
            }
        }
        let mut tools: Vec<Value> = Vec::new();
        let mut namespaces: Vec<Value> = Vec::new();
        for t in crate::mcp::tool_defs()
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            let n = t["name"].as_str().unwrap_or("");
            if n.is_empty() || n == "codemode" {
                continue;
            }
            tools.push(json!({
                "name": n,
                "namespace": "jarvis",
                "description": t["description"],
                "inputSchema": t["inputSchema"],
            }));
        }
        namespaces.push(json!({
            "name": "jarvis",
            "description": "Herramientas propias de Real CLI: archivos, shell, tareas, subagentes y equipo."
        }));

        // Cada servidor se conecta en su hilo: uno lento no frena a los demas.
        let cfg = self.cfg.clone();
        let results: Vec<(String, Result<Client, String>)> = thread::scope(|scope| {
            let hs: Vec<_> = cfg
                .into_iter()
                .map(|(name, c)| {
                    scope.spawn(move || {
                        let r = Client::connect(&name, &c);
                        (name, r)
                    })
                })
                .collect();
            hs.into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| ("?".to_string(), Err("fallo interno".to_string())))
                })
                .collect()
        });
        for (name, res) in results {
            match res {
                Ok(client) => {
                    let desc = if client.instructions.trim().is_empty() {
                        client.server_info["name"]
                            .as_str()
                            .unwrap_or("")
                            .to_string()
                    } else {
                        client.instructions.clone()
                    };
                    namespaces.push(json!({ "name": name, "description": desc }));
                    for t in &client.tools {
                        let tn = t["name"].as_str().unwrap_or("");
                        if tn.is_empty() {
                            continue;
                        }
                        tools.push(json!({
                            "name": format!("mcp__{name}__{tn}"),
                            "namespace": name,
                            "description": t["description"],
                            "inputSchema": t["inputSchema"],
                        }));
                    }
                    if let Ok(mut map) = self.servers.lock() {
                        map.entry(name.clone())
                            .or_insert_with(|| Arc::new(Mutex::new(client)));
                    }
                }
                Err(e) => namespaces.push(json!({ "name": name, "error": e })),
            }
        }

        let mut servers: Vec<String> = self.cfg.iter().map(|(n, _)| n.clone()).collect();
        servers.sort();
        let v = json!({
            "at": now_secs(),
            "cwd": cwd(),
            "servers": servers,
            "tools": tools,
            "namespaces": namespaces,
        });
        let p = cache_path();
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        let _ = fs::write(p, serde_json::to_vec(&v).unwrap_or_default());
        v
    }

    fn cache_ok(&self, v: &Value) -> bool {
        let at = v["at"].as_u64().unwrap_or(0);
        if now_secs().saturating_sub(at) > CACHE_TTL {
            return false;
        }
        if v["cwd"].as_str() != Some(cwd().as_str()) {
            return false;
        }
        let mut want: Vec<String> = self.cfg.iter().map(|(n, _)| n.clone()).collect();
        want.sort();
        let have: Vec<String> = v["servers"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let defs = crate::mcp::tool_defs();
        let live: Vec<&str> = defs
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str())
            .filter(|n| *n != "codemode")
            .collect();
        let cached: Vec<&str> = v["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["namespace"] == "jarvis")
            .filter_map(|t| t["name"].as_str())
            .collect();
        want == have && live == cached
    }

    fn store_value(&self, key: String, value: Value) -> Result<(), String> {
        let mut g = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if value.is_null() {
            g.remove(&key);
        } else {
            g.insert(key, value);
        }
        let obj = Value::Object(g.clone().into_iter().collect());
        let text = serde_json::to_string(&obj).map_err(|e| e.to_string())?;
        if text.len() > STORE_MAX {
            return Err(format!(
                "store lleno: {} bytes (máximo {STORE_MAX})",
                text.len()
            ));
        }
        let p = store_path();
        if let Some(d) = p.parent() {
            let _ = fs::create_dir_all(d);
        }
        fs::write(p, text).map_err(|e| format!("no pude guardar store: {e}"))
    }

    fn load_value(&self, key: &str) -> Value {
        self.store
            .lock()
            .map(|g| g.get(key).cloned().unwrap_or(Value::Null))
            .unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_split_into_server_and_tool() {
        assert_eq!(
            split_tool("mcp__roblox-studio__screen_capture"),
            Some(("roblox-studio".to_string(), "screen_capture".to_string()))
        );
        assert_eq!(
            split_tool("@roblox-studio/screen_capture"),
            Some(("roblox-studio".to_string(), "screen_capture".to_string()))
        );
        assert_eq!(split_tool("read"), None);
    }

    #[test]
    fn http_responses_parse_json_and_sse() {
        let (status, headers, body) = parse_http(
            "HTTP/1.1 200 OK\r\nMcp-Session-Id: abc\r\nContent-Type: application/json\r\n\r\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}",
        );
        assert_eq!(status, 200);
        assert_eq!(
            headers.get("mcp-session-id").map(String::as_str),
            Some("abc")
        );
        assert_eq!(rpc_message(&body, 1).unwrap()["result"], json!({}));

        let sse =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"ok\":true}}\n\n";
        assert_eq!(rpc_message(sse, 7).unwrap()["result"]["ok"], json!(true));
        assert!(rpc_message(sse, 8).is_none());
    }

    #[test]
    fn server_names_accept_underscore_or_hyphen() {
        if let Some((n, _)) = resolve_server("roblox_studio") {
            assert_eq!(n, "roblox-studio");
        }
        if let Some((n, _)) = resolve_server("roblox-studio") {
            assert_eq!(n, "roblox-studio");
        }
    }

    #[test]
    fn content_text_joins_text_and_marks_errors() {
        let ok = json!({ "content": [{ "type": "text", "text": "hola" }, { "type": "text", "text": "mundo" }] });
        assert_eq!(content_text(&ok).unwrap(), "hola\nmundo");
        let bad = json!({ "content": [{ "type": "text", "text": "boom" }], "isError": true });
        assert_eq!(content_text(&bad).unwrap_err(), "boom");
    }
}
