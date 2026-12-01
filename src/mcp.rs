// Servidor MCP propio de jarvis-code: herramientas que Kiro usa dentro de la sesion ACP.
// Modos: `--mcp <cwd>` (servidor por stdio), `--tool <nombre> <json>` (una herramienta suelta) y
// `--codemode-bridge` (puente que atiende los scripts de codemode, con todas las herramientas).
use regex::RegexBuilder;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const MAX_OUT: usize = 30_000;
const HIDDEN_RO: [&str; 8] = [
    "write", "edit", "bash", "codemode", "job", "harness", "chain", "desktop",
];
const SKIP_DIRS: [&str; 5] = [".git", "node_modules", "target", ".venv", "__pycache__"];

const PRELUDE: &str = r##"
const { spawn } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const vm = require('vm');

(async () => {
const EXE = __EXE__;
const CODE = __CODE_JSON__;
const NEED_CATALOG = __NEED_CATALOG__;
const MAX_CALLS = 100000;

// Puente con las herramientas: un solo proceso que mantiene los servidores MCP conectados y
// atiende varias llamadas a la vez (Promise.all). Cada llamada es una linea NDJSON.
const bridge = spawn(EXE, ['--codemode-bridge'], {
  stdio: ['pipe', 'pipe', 'ignore'],
  windowsHide: true,
  env: { ...process.env, JARVIS_IN_CODEMODE: '1' },
});

let seq = 0;
const pending = new Map();
let buffered = '';
bridge.stdout.setEncoding('utf8');
bridge.stdout.on('data', (chunk) => {
  buffered += chunk;
  let i;
  while ((i = buffered.indexOf('\n')) >= 0) {
    const line = buffered.slice(0, i).trim();
    buffered = buffered.slice(i + 1);
    if (!line) continue;
    let msg;
    try { msg = JSON.parse(line); } catch { continue; }
    const p = pending.get(msg.id);
    if (!p) continue;
    pending.delete(msg.id);
    if (msg.ok) p.resolve(msg.value);
    else p.reject(new Error(msg.error || 'la herramienta falló'));
  }
});
bridge.on('exit', () => {
  for (const p of pending.values()) p.reject(new Error('el puente de herramientas se cerró'));
  pending.clear();
});

function rpc(op, extra) {
  if (seq > MAX_CALLS) return Promise.reject(new Error('demasiadas llamadas en un script'));
  const id = ++seq;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try {
      bridge.stdin.write(JSON.stringify(Object.assign({ id, op }, extra || {})) + '\n');
    } catch (e) {
      pending.delete(id);
      reject(e);
    }
  });
}
// Cada llamada se apunta para poder decir, si el script falla, que herramientas ya se ejecutaron.
const calls = [];
const call = (name, args) => {
  const entry = { name: String(name), status: 'running' };
  calls.push(entry);
  return rpc('call', { tool: name, args: args || {} }).then(
    (v) => { entry.status = 'ok'; return v; },
    (e) => { entry.status = 'failed'; throw e; },
  );
};
// tools.<nombre>(args): cualquier herramienta de la sesión, incluidas las de los servidores MCP.
const tools = new Proxy({}, { get: (_, name) => (args) => call(String(name), args) });

const items = [];
const logs = [];
let images = 0;
const text = (v) => items.push(typeof v === 'string' ? v : JSON.stringify(v, null, 2));
const log = (...a) => logs.push(a.map((x) => (typeof x === 'string' ? x : JSON.stringify(x))).join(' '));
console.log = console.info = console.warn = console.error = console.debug = log;

function image(v) {
  let mime, data;
  if (typeof v === 'string' && v.startsWith('data:')) {
    const m = /^data:([^;,]+);base64,(.*)$/s.exec(v);
    if (!m) throw new Error('image(): data URL no válida');
    mime = m[1];
    data = m[2];
  } else if (v && v.type === 'image' && v.data) {
    mime = v.mimeType || 'image/png';
    data = v.data;
  } else {
    throw new Error('image(): usa un data URL o { type: "image", data, mimeType }');
  }
  const ext = mime.split('/')[1].replace('jpeg', 'jpg');
  const file = path.join(os.tmpdir(), 'jarvis-codemode-' + process.pid + '-' + (++images) + '.' + ext);
  fs.writeFileSync(file, Buffer.from(data, 'base64'));
  items.push('[imagen ' + mime + ' guardada en ' + file + ']');
}

const store = (k, v) => rpc('store', { key: String(k), value: v === undefined ? null : v });
const load = (k) => rpc('load', { key: String(k) });

let catalog = null;
const getCatalog = () => (catalog ||= rpc('list'));

function tokens(s) {
  return String(s || '').toLowerCase().split(/[^a-z0-9_]+/).filter(Boolean);
}
async function searchTools(query, opts) {
  const o = opts || {};
  const cat = await getCatalog();
  const q = tokens(query);
  const limit = o.limit || 8;
  const ns = o.namespace ? String(o.namespace).replace(/-/g, '_') : null;
  const scored = [];
  for (const t of cat.tools || []) {
    if (ns && String(t.namespace).replace(/-/g, '_') !== ns) continue;
    const name = String(t.name || '').toLowerCase();
    const desc = String(t.description || '').toLowerCase();
    let score = 0;
    for (const w of q) {
      if (name.includes(w)) score += 5;
      if (desc.includes(w)) score += 1;
    }
    if (score > 0) scored.push([score, { name: t.name, description: t.description }]);
  }
  scored.sort((a, b) => b[0] - a[0]);
  return scored.slice(0, limit).map((x) => x[1]);
}

function tsType(s) {
  if (!s) return 'unknown';
  if (s.enum) return s.enum.map((e) => JSON.stringify(e)).join(' | ');
  if (s.anyOf || s.oneOf) return (s.anyOf || s.oneOf).map(tsType).join(' | ');
  if (s.type === 'array') return '(' + tsType(s.items) + ')[]';
  if (s.type === 'integer' || s.type === 'number') return 'number';
  if (s.type === 'boolean') return 'boolean';
  if (s.type === 'object' || s.properties) return '{ [k: string]: unknown }';
  return 'string';
}
function tsDecl(t) {
  const schema = t.inputSchema || {};
  const props = schema.properties || {};
  const req = new Set(schema.required || []);
  const lines = Object.entries(props).map(([k, v]) => '    ' + k + (req.has(k) ? '' : '?') + ': ' + tsType(v) + ';');
  return 'declare const tools: { ' + JSON.stringify(t.name) + ': (input: {\n' + lines.join('\n') + '\n  }) => Promise<string> };';
}
// Nombre que usa el script: todo lo que no vale en un identificador pasa a _ (mcp__roblox-studio__x
// y mcp__roblox_studio__x son la misma herramienta).
function jsName(name) {
  let out = '';
  for (const ch of String(name)) {
    const valid = out === '' ? /^[A-Za-z_$]$/.test(ch) : /^[A-Za-z0-9_$]$/.test(ch);
    out += valid ? ch : '_';
  }
  return out === '' ? '_' : out;
}
async function describeTool(name) {
  const cat = await getCatalog();
  const want = jsName(name);
  const t = (cat.tools || []).find((x) => jsName(x.name) === want);
  if (!t) return undefined;
  return { name: t.name, description: t.description, declaration: tsDecl(t) };
}
async function describeNamespace(name) {
  const cat = await getCatalog();
  const want = String(name).replace(/-/g, '_');
  const ns = (cat.namespaces || []).find((x) => String(x.name).replace(/-/g, '_') === want);
  if (!ns) return undefined;
  return {
    name: ns.name,
    description: ns.description,
    error: ns.error,
    tools: (cat.tools || [])
      .filter((t) => String(t.namespace).replace(/-/g, '_') === want)
      .map((t) => ({ name: t.name, description: t.description })),
  };
}

class Stop { }
const exit = () => { throw new Stop(); };

// El script se compila aparte (vm.Script) en vez de incrustarlo en este fichero: asi una linea
// `})();` del script no cierra la funcion que lo envuelve, y los errores de sintaxis dicen la
// linea real (lineOffset descuenta la linea del envoltorio).
Object.assign(globalThis, {
  tools, text, image, store, load, searchTools, describeTool, describeNamespace, exit,
});

const started = Date.now();
let failed = null;
let run = null;
try {
  run = new vm.Script('(async () => {"use strict";\n' + CODE + '\n})()', {
    filename: 'codemode.js',
    lineOffset: -1,
  });
} catch (e) {
  failed = e;
}
if (!failed) {
  try {
    if (NEED_CATALOG) {
      const cat = await getCatalog();
      globalThis.ALL_TOOLS = (cat.tools || []).map((t) => ({ name: t.name, description: t.description }));
    }
    const r = await run.runInThisContext();
    if (r !== undefined) text(r);
  } catch (e) {
    if (!(e instanceof Stop)) failed = e;
  }
}

const secs = ((Date.now() - started) / 1000).toFixed(1);
const out = [];
out.push((failed ? 'Script failed' : 'Script completed') + '\nWall time ' + secs + ' seconds\nOutput:');
if (items.length === 1) {
  out.push(items[0]);
} else if (items.length > 1) {
  items.forEach((item, i) => {
    out.push('==> text ' + (i + 1) + '/' + items.length + ' <==');
    out.push(item);
  });
}
if (logs.length) {
  out.push('<console_output>');
  out.push(logs.join('\n'));
  out.push('</console_output>');
}
if (failed) {
  const raw = failed && failed.stack ? failed.stack : (failed && failed.name ? failed.name : 'Error') + ': ' + (failed && failed.message ? failed.message : String(failed));
  // Fuera las lineas del prelude y de node: solo interesan las del script.
  const head = String(raw)
    .split('\n')
    .filter((l) => !/jarvis-codemode-|node:internal|node:vm/.test(l))
    .join('\n')
    .trim();
  const shown = calls.slice(0, 40).map((c) => c.name + ' (' + c.status + ')');
  if (calls.length > shown.length) shown.push('y ' + (calls.length - shown.length) + ' más');
  const summary = calls.length === 0
    ? 'No tool calls were made.'
    : 'Tool calls made before the failure (they are not undone): ' + shown.join(', ');
  out.push('Script error:\n' + head + '\n\n' + summary);
}
process.stdout.write(out.join('\n'));
// Se cierra el stdin del puente y se deja que termine solo: asi mata a los servidores MCP que
// abrio. El plazo de codemode es la red de seguridad si se queda colgado.
try { bridge.stdin.end(); } catch { }
})();
"##;

pub fn cli_entry() -> Option<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--mcp") => {
            if let Some(cwd) = args.get(1) {
                let _ = std::env::set_current_dir(cwd);
            }
            serve();
            Some(ExitCode::SUCCESS)
        }
        Some("--codemode-bridge") => {
            crate::mcpc::bridge();
            Some(ExitCode::SUCCESS)
        }
        Some("--tool") => {
            let name = args.get(1).cloned().unwrap_or_default();
            let a: Value = args
                .get(2)
                .and_then(|x| serde_json::from_str(x).ok())
                .unwrap_or(json!({}));
            match if name.starts_with("mcp__") {
                proxy::call(&name, &a)
            } else {
                run_tool(&name, &a)
            } {
                Ok(o) => {
                    print!("{o}");
                    Some(ExitCode::SUCCESS)
                }
                Err(e) => {
                    print!("{e}");
                    Some(ExitCode::FAILURE)
                }
            }
        }
        _ => None,
    }
}

pub fn servers(cwd: &str) -> Value {
    if std::env::var("JARVIS_NO_TOOLS").is_ok() {
        return json!([]);
    }
    match std::env::current_exe() {
        Ok(exe) => {
            json!([{ "name": "jarvis", "command": exe.display().to_string(), "args": ["--mcp", cwd], "env": [{ "name": "JARVIS_ORCH_KEY", "value": std::process::id().to_string() }, { "name": "REAL_BACKEND", "value": crate::ext::backend() }] }])
        }
        Err(_) => json!([]),
    }
}

pub(crate) fn ok(id: &Value, r: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": r })
}

/// Herramientas que no comparten estado en disco con las demas y pueden tardar: se atienden en
/// un hilo propio para que varias llamadas del motor (o de un script de codemode) avancen a la vez
/// y el servidor siga respondiendo a ping y a las cancelaciones mientras tanto.
pub(crate) fn parallel_safe(name: &str) -> bool {
    matches!(
        name,
        "subagent"
            | "chain"
            | "webfetch"
            | "bash"
            | "codemode"
            | "read"
            | "list"
            | "glob"
            | "grep"
            | "team_wait"
    )
}

fn send_line(out: &Arc<Mutex<io::Stdout>>, v: &Value) {
    let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

/// Atiende una llamada larga en su hilo. Si el motor mando progressToken, cada pocos segundos se le
/// avisa de que sigue viva: los clientes que cortan por inactividad no dan por muerto a un subagente.
fn call_in_thread(out: Arc<Mutex<io::Stdout>>, id: Value, params: Value) {
    thread::spawn(move || {
        let key = id.to_string();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let token = params["_meta"]["progressToken"].clone();
        if !token.is_null() {
            let (out2, done2) = (out.clone(), done.clone());
            let name = params["name"].as_str().unwrap_or("").to_string();
            thread::spawn(move || {
                let started = std::time::Instant::now();
                let mut n = 0u64;
                loop {
                    for _ in 0..50 {
                        thread::sleep(Duration::from_millis(100));
                        if done2.load(std::sync::atomic::Ordering::SeqCst) {
                            return;
                        }
                    }
                    n += 1;
                    send_line(
                        &out2,
                        &json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {
                            "progressToken": token,
                            "progress": n,
                            "message": format!("{name} en marcha ({}s)", started.elapsed().as_secs())
                        } }),
                    );
                }
            });
        }
        crate::subagent::bind_request(Some(key.clone()));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(&params)))
            .unwrap_or_else(|_| {
                json!({ "content": [{ "type": "text", "text": "la herramienta fallo de forma inesperada" }], "isError": true })
            });
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::subagent::end_request(&key);
        send_line(&out, &ok(&id, result));
    });
}

/// Servidores MCP del usuario dentro del servidor local (recarga en caliente).
///
/// Los servidores de `.jarvis/mcp.json` no se le pasan al motor al abrir la sesion: los conecta este
/// mismo proceso y expone sus herramientas como `mcp__<servidor>__<herramienta>` (el mismo nombre
/// que ya usa codemode). Asi un cambio en mcp.json (anadir, quitar o tocar un servidor) entra sin
/// reiniciar nada: un vigilante reconecta, rehace la lista y avisa al motor con
/// `notifications/tools/list_changed`. Con REAL_MCP_DIRECT=1 se vuelve al modo antiguo.
mod proxy {
    use super::*;
    use std::collections::HashMap;

    type Clients = HashMap<String, Arc<Mutex<crate::mcpc::Client>>>;

    static DEFS: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    static CLIENTS: Mutex<Option<Clients>> = Mutex::new(None);
    static REBUILD: Mutex<()> = Mutex::new(());

    pub(super) fn defs() -> Vec<Value> {
        DEFS.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn client(server: &str) -> Result<Arc<Mutex<crate::mcpc::Client>>, String> {
        let (real, cfg) = crate::mcpc::resolve_server(server).ok_or_else(|| {
            format!("servidor MCP desconocido: {server}. Revisa .jarvis/mcp.json")
        })?;
        let mut guard = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(Clients::new);
        if let Some(c) = map.get(&real) {
            return Ok(c.clone());
        }
        let c = Arc::new(Mutex::new(crate::mcpc::Client::connect(&real, &cfg)?));
        map.insert(real, c.clone());
        Ok(c)
    }

    /// Reconecta todos los servidores de mcp.json y deja lista su catalogo de herramientas.
    /// Se llama al arrancar y cada vez que cambia mcp.json; una sola vez a la vez.
    pub(super) fn rebuild() {
        let _g = REBUILD.lock().unwrap_or_else(|e| e.into_inner());
        // Suelta las conexiones viejas: Client se lleva consigo el proceso hijo.
        *CLIENTS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let mut list: Vec<Value> = Vec::new();
        for (name, _) in crate::ext::mcp_cfg() {
            let Some((real, cfg)) = crate::mcpc::resolve_server(&name) else {
                continue;
            };
            let Ok(c) = crate::mcpc::Client::connect(&real, &cfg) else {
                continue;
            };
            for t in &c.tools {
                let tool = t["name"].as_str().unwrap_or("");
                if tool.is_empty() {
                    continue;
                }
                let desc = t["description"].as_str().unwrap_or("");
                list.push(json!({
                    "name": format!("mcp__{real}__{tool}"),
                    "description": if desc.is_empty() {
                        format!("[MCP {real}]")
                    } else {
                        format!("[MCP {real}] {desc}")
                    },
                    "inputSchema": if t["inputSchema"].is_null() {
                        json!({ "type": "object", "properties": {} })
                    } else {
                        t["inputSchema"].clone()
                    },
                }));
            }
            CLIENTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(Clients::new)
                .insert(real, Arc::new(Mutex::new(c)));
        }
        *DEFS.lock().unwrap_or_else(|e| e.into_inner()) = list;
    }

    pub(super) fn call(name: &str, args: &Value) -> Result<String, String> {
        if orch_active() {
            return Err(format!(
                "{name} bloqueado: modo orquestador (full delegation). No lees, ni editas, ni ejecutas nada: delega esto en un subagente con la herramienta subagent."
            ));
        }
        let (server, tool) = name
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
            .ok_or_else(|| format!("nombre de herramienta MCP no valido: {name}"))?;
        let c = client(server)?;
        let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
        let r = c.call(tool, args, Duration::from_secs(600))?;
        crate::mcpc::content_text(&r)
    }

    /// Huella de los mcp.json que se miran: global, del proyecto y de cada power.
    pub(super) fn signature() -> u64 {
        fn mix(h: &mut u64, p: &Path, md: &fs::Metadata) {
            for b in p.to_string_lossy().as_bytes() {
                *h ^= u64::from(*b);
                *h = h.wrapping_mul(0x100_0000_01b3);
            }
            if let Ok(t) = md.modified() {
                if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
                    *h ^= d.as_nanos() as u64;
                    *h = h.wrapping_mul(0x100_0000_01b3);
                }
            }
            *h ^= md.len();
            *h = h.wrapping_mul(0x100_0000_01b3);
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut files: Vec<PathBuf> = Vec::new();
        for r in crate::ext::roots() {
            files.push(r.join("mcp.json"));
            if let Ok(rd) = fs::read_dir(r.join("powers")) {
                for e in rd.flatten() {
                    if e.path().is_dir() {
                        files.push(e.path().join("mcp.json"));
                    }
                }
            }
        }
        for f in files {
            if let Ok(md) = fs::metadata(&f) {
                mix(&mut h, &f, &md);
            }
        }
        h
    }
}

fn proxy_defs() -> Vec<Value> {
    if std::env::var_os("JARVIS_IN_CODEMODE").is_some()
        || std::env::var_os("REAL_MCP_DIRECT").is_some()
    {
        return Vec::new();
    }
    proxy::defs()
}

/// Archivo de cancelacion de la sesion: lo escribe Real al pulsar Esc. Las herramientas en marcha
/// lo miran continuamente, porque el motor cancela su turno pero no puede matar por si solo un
/// comando o un script que ya esta corriendo en el servidor de herramientas.
pub fn cancel_flag_path(key: &str) -> PathBuf {
    let h = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(h)
        .join(".jarvis")
        .join(format!("cancel-{key}.flag"))
}

pub fn set_cancel(key: &str, on: bool) {
    let p = cancel_flag_path(key);
    if !on {
        let _ = fs::remove_file(&p);
        return;
    }
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    let _ = fs::write(&p, "1");
}

/// El usuario pulso Esc en esta sesion: lo que este corriendo debe pararse.
pub fn cancel_requested() -> bool {
    let Ok(key) = std::env::var("JARVIS_ORCH_KEY") else {
        return false;
    };
    let p = cancel_flag_path(key.trim());
    let Ok(md) = fs::metadata(&p) else {
        return false;
    };
    // Una marca vieja (un cierre brusco la deja) no cancela nada.
    md.modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|age| age < Duration::from_secs(600))
        .unwrap_or(true)
}

/// El motor ya hizo initialize: solo desde ahi tiene sentido avisarle de cambios en la lista.
static INITIALIZED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn notify_changed(out: &Arc<Mutex<io::Stdout>>) {
    // Un aviso antes de initialize desconcierta a algunos motores: se espera a que conteste.
    let mut waited = 0u32;
    while !INITIALIZED.load(std::sync::atomic::Ordering::SeqCst) && waited < 400 {
        thread::sleep(Duration::from_millis(50));
        waited += 1;
    }
    let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(
        o,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
    );
    let _ = o.flush();
}

/// Avisa al motor cuando entra o sale el modo orquestador: la lista de herramientas cambia sola y
/// el agente se entera en el acto, sin reiniciar la sesion y sin que nadie se lo tenga que decir.
fn watch_orch(out: Arc<Mutex<io::Stdout>>) {
    if std::env::var_os("JARVIS_SUBAGENT").is_some() {
        return;
    }
    thread::spawn(move || {
        let mut last = orch_active();
        loop {
            thread::sleep(Duration::from_millis(500));
            let now = orch_active();
            if now == last {
                continue;
            }
            last = now;
            notify_changed(&out);
        }
    });
}

/// Vigila los mcp.json: si cambia uno, reconecta los servidores y le da al motor la lista nueva.
/// Ni se reinicia la sesion ni se pierde la conversacion.
fn watch_mcp_cfg(out: Arc<Mutex<io::Stdout>>) {
    if std::env::var_os("JARVIS_SUBAGENT").is_some()
        || std::env::var_os("REAL_MCP_DIRECT").is_some()
    {
        return;
    }
    thread::spawn(move || {
        let mut last = proxy::signature();
        let first = out.clone();
        thread::spawn(move || {
            proxy::rebuild();
            notify_changed(&first);
        });
        loop {
            thread::sleep(Duration::from_millis(1200));
            let now = proxy::signature();
            if now == last {
                continue;
            }
            last = now;
            let after = out.clone();
            thread::spawn(move || {
                proxy::rebuild();
                notify_changed(&after);
            });
        }
    });
}

/// Esc del usuario: para los subagentes. Es lo mismo que hace el motor con notifications/cancelled,
/// pero por archivo, porque un turno atascado en un comando o en un script no llega a avisar.
fn watch_cancel() {
    if std::env::var_os("JARVIS_SUBAGENT").is_some() {
        return;
    }
    thread::spawn(move || {
        let mut last = false;
        loop {
            thread::sleep(Duration::from_millis(400));
            let now = cancel_requested();
            if now && !last {
                crate::subagent::cancel_all_running();
            }
            last = now;
        }
    });
}

fn serve() {
    let stdin = io::stdin();
    let out = Arc::new(Mutex::new(io::stdout()));
    watch_team(out.clone());
    watch_flag(out.clone(), crate::codemode::enabled);
    watch_flag(out.clone(), crate::desktop::enabled);
    watch_orch(out.clone());
    watch_mcp_cfg(out.clone());
    watch_cancel();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(method) = msg["method"].as_str() else {
            continue;
        };
        let Some(id) = msg.get("id").filter(|v| !v.is_null()) else {
            // Notificacion. La unica que importa: el motor cancelo una llamada en marcha (Esc del
            // usuario), asi que los subagentes que esa llamada esperaba se paran.
            if method == "notifications/cancelled" {
                let req = &msg["params"]["requestId"];
                if !req.is_null() {
                    crate::subagent::cancel_request(&req.to_string());
                }
            }
            continue;
        };
        let id = id.clone();
        let reply = match method {
            "initialize" => {
                let ver = msg["params"]["protocolVersion"]
                    .as_str()
                    .unwrap_or("2024-11-05");
                INITIALIZED.store(true, std::sync::atomic::Ordering::SeqCst);
                ok(
                    &id,
                    json!({ "protocolVersion": ver, "capabilities": { "tools": { "listChanged": true } }, "serverInfo": { "name": "jarvis", "version": env!("CARGO_PKG_VERSION") } }),
                )
            }
            "ping" => ok(&id, json!({})),
            "tools/list" => ok(&id, json!({ "tools": tool_defs() })),
            "tools/call" => {
                if parallel_safe(msg["params"]["name"].as_str().unwrap_or("")) {
                    call_in_thread(out.clone(), id, msg["params"].clone());
                    continue;
                }
                ok(&id, call(&msg["params"]))
            }
            _ => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("metodo no soportado: {method}") } })
            }
        };
        send_line(&out, &reply);
    }
    // El motor cerro el servidor: los agentes en primer plano que esperaba no deben quedar huerfanos.
    crate::subagent::shutdown_owned();
}

/// Las herramientas team_* solo salen en tools/list con el modo equipo activo. Cuando /equipo lo
/// cambia, se avisa a Kiro con notifications/tools/list_changed y Kiro vuelve a pedir la lista.
fn watch_team(out: Arc<Mutex<io::Stdout>>) {
    if std::env::var_os("JARVIS_SUBAGENT").is_some() {
        return;
    }
    let Ok(key) = std::env::var("JARVIS_ORCH_KEY") else {
        return;
    };
    thread::spawn(move || {
        let mut last = crate::team::enabled(&key);
        loop {
            thread::sleep(Duration::from_millis(800));
            let now = crate::team::enabled(&key);
            if now == last {
                continue;
            }
            last = now;
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(
                o,
                "{}",
                json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
            );
            let _ = o.flush();
        }
    });
}

fn watch_flag(out: Arc<Mutex<io::Stdout>>, enabled: fn(&str) -> bool) {
    if std::env::var_os("JARVIS_SUBAGENT").is_some() {
        return;
    }
    let Ok(key) = std::env::var("JARVIS_ORCH_KEY") else {
        return;
    };
    thread::spawn(move || {
        let mut last = enabled(&key);
        loop {
            thread::sleep(Duration::from_millis(800));
            let now = enabled(&key);
            if now == last {
                continue;
            }
            last = now;
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(
                o,
                "{}",
                json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
            );
            let _ = o.flush();
        }
    });
}

fn call(p: &Value) -> Value {
    let name = p["name"].as_str().unwrap_or("");
    let args = p.get("arguments").cloned().unwrap_or(json!({}));
    let res = if name.starts_with("mcp__") {
        proxy::call(name, &args)
    } else {
        run_tool(name, &args)
    };
    match res {
        Ok(s) => json!({ "content": [{ "type": "text", "text": trunc(s) }], "isError": false }),
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

fn def(name: &str, desc: &str, props: Value, req: &[&str]) -> Value {
    json!({ "name": name, "description": desc, "inputSchema": { "type": "object", "properties": props, "required": req } })
}

pub(crate) fn tool_defs() -> Value {
    let sub = std::env::var("JARVIS_SUBAGENT").is_ok();
    let ro = std::env::var("JARVIS_READONLY").is_ok();
    let only = crate::codemode::only_mode();
    let orch = orch_active();
    let mut all = all_defs();
    if let Some(a) = all.as_array_mut() {
        a.extend(crate::harness::custom_defs());
        a.extend(crate::team::defs());
        a.extend(crate::desktop::defs());
    }
    let mut defs: Vec<Value> = all
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|t| {
            let n = t["name"].as_str().unwrap_or("");
            if only {
                // Modo solo-codemode: el agente solo ve codemode y todo.
                return crate::codemode::visible(n);
            }
            // Modo orquestador: no se le muestran las herramientas que no puede usar. Antes las
            // veia, las intentaba y chocaba contra el bloqueo en cada paso.
            if orch && !orch_allowed(n) {
                return false;
            }
            !(sub && (n == "subagent" || n == "chain")) && !(ro && HIDDEN_RO.contains(&n))
        })
        .collect();
    // Servidores MCP de .jarvis/mcp.json, servidos por este mismo proceso.
    if !sub && !only {
        defs.extend(proxy_defs());
    }
    Value::Array(defs)
}

pub(crate) fn all_defs() -> Value {
    Value::Array(vec![
        def("read", "Read a text file with line numbers. Use offset (1-based line) and limit for big files.", json!({ "path": { "type": "string" }, "offset": { "type": "integer" }, "limit": { "type": "integer" } }), &["path"]),
        def("write", "Create or overwrite a file with the given content. Creates missing folders. The path is claimed for you: if another agent is editing it the call fails and names its owner (send that agent a message instead of insisting); outside your write scope it also fails.", json!({ "path": { "type": "string" }, "content": { "type": "string" } }), &["path", "content"]),
        def("edit", "Replace exact text in a file. old_text must match once, unless replace_all is true. The path is claimed for you: if another agent is editing it the call fails and names its owner (message that agent instead of insisting); outside your write scope it also fails.", json!({ "path": { "type": "string" }, "old_text": { "type": "string" }, "new_text": { "type": "string" }, "replace_all": { "type": "boolean" } }), &["path", "old_text", "new_text"]),
        def("list", "List the files and folders of a directory (default: current directory).", json!({ "path": { "type": "string" } }), &[]),
        def("glob", "Find files by glob pattern, like src/**/*.rs or *.toml. Skips .git, node_modules and target.", json!({ "pattern": { "type": "string" }, "path": { "type": "string" } }), &["pattern"]),
        def("grep", "Search file contents with a regex. Returns file:line: text. Optional glob filter.", json!({ "pattern": { "type": "string" }, "path": { "type": "string" }, "glob": { "type": "string" }, "ignore_case": { "type": "boolean" }, "limit": { "type": "integer" } }), &["pattern"]),
        def("bash", "Run a shell command (cmd on Windows, sh elsewhere). Returns combined output and exit code. timeout is in seconds (default 120). Set background:true for long-running commands (servers, watchers): it returns a job id at once, and the job tool reads its output or kills it. rg and fd live in .jarvis/bin and are already on PATH.", json!({ "command": { "type": "string" }, "timeout": { "type": "integer" }, "cwd": { "type": "string" }, "background": { "type": "boolean" } }), &["command"]),
        def("todo", "Mandatory progress list for every task that may implement, adjust, execute or change something, including one-step work. Call it before the first mutating tool and send the full list every time. Keep exactly one item in_progress while work remains, set an item to review when it is finished but not yet verified (nothing is truly done until settled with observed evidence), mark it completed only after verifying, then activate the next item. Existing items cannot be removed, renamed, skipped or moved backwards. status: pending, in_progress, review, completed.", json!({ "todos": { "type": "array", "minItems": 1, "maxItems": 12, "items": { "type": "object", "properties": { "content": { "type": "string", "maxLength": 180 }, "status": { "type": "string", "enum": ["pending", "in_progress", "review", "completed"] } }, "required": ["content", "status"] } } }), &["todos"]),
        def("think", "Plan tool: before a non-trivial step, write the plan you will follow: the steps, key constraints, what to verify, and which option you pick as the next action. It changes nothing on disk and the user only sees that you called it, never the content. Call it to lay out the approach, to choose between options, and to adjust the plan after a mistake. Useful when the model has no native thinking mode.", json!({ "thought": { "type": "string", "description": "your plan, a few short lines" }, "next": { "type": "string", "description": "the immediate next action you will take" } }), &["thought"]),
        def("webfetch", "Download a web page or URL and return its text (HTML tags removed).", json!({ "url": { "type": "string" } }), &["url"]),
        crate::ext::memory_def(),
        crate::jobs::def(),
        crate::harness::def(),
        crate::ext::skill_def(),
        crate::ext::estilo_def(),
        def("subagent", "Delegate work to subagents: separate agent sessions, each with its own empty context and its own chat, that do one task and return only a final report. agent: explore (read-only search and analysis of the code), review (read-only code review), general (can edit files and run commands) or a custom agent from .jarvis/agents. A subagent sees nothing of this conversation, so prompt must carry the goal, the exact paths, what is out of scope and the report you want back. Give every task a short name (name: backend, letters and dashes) so the user sees roles instead of ids, and a scope (scope: the paths it may write, like src/api/**). write and edit outside that scope are refused, and two agents can never hold the same file at once, so give each writing task its own files. In orchestrator mode (and inside codemode) every launch always returns at once with the ids: agents run in the background and their reports reach you on their own between turns. THREE WAYS TO RUN: (1) one task: {agent, prompt} runs to completion and returns the report. (2) parallel batch: {\"tasks\":[{\"agent\":\"explore\",\"prompt\":\"...\"},{\"agent\":\"general\",\"prompt\":\"...\"}]} runs all of them AT THE SAME TIME and returns every report in one answer, in order; use it whenever the pieces are independent, and never give two writing agents the same file. agent, model, effort and timeout given next to tasks apply to every task that does not set its own. (3) background: add background:true (to one task or to a batch) to get the ids at once and keep working; each result is delivered to you automatically when it is ready, and the agent then stays alive with its context so you can send it follow-ups with the message tool. ACTIONS: {\"action\":\"wait\",\"ids\":[...]} blocks until those background agents finish (no ids = all of them; wait = max seconds, default 300) and returns their reports; {\"action\":\"collect\",\"id\":\"...\"} returns one result or, if it is still working, its latest activity; {\"action\":\"list\"} shows every subagent with status, time and task; {\"action\":\"files\"} lists which agent holds each file right now; {\"action\":\"stop\",\"id\":\"...\"} stops one (id \"todos\" stops all). model and effort pick the model and thinking level (default: what the user set with /subconf). timeout is seconds per agent (default 600, max 3600). Read the reports critically and verify what matters: they are evidence, not truth.", json!({ "agent": { "type": "string", "description": "explore, review, general or a custom agent name" }, "prompt": { "type": "string", "description": "the full task; the subagent has no other context" }, "tasks": { "type": "array", "description": "parallel batch: each item is {agent, prompt, model, effort, timeout}", "maxItems": 16, "items": { "type": "object", "properties": { "agent": { "type": "string" }, "prompt": { "type": "string" }, "name": { "type": "string" }, "scope": { "type": "array", "items": { "type": "string" } }, "model": { "type": "string" }, "effort": { "type": "string" }, "timeout": { "type": "integer" } }, "required": ["prompt"] } }, "name": { "type": "string", "description": "short role name shown to the user, e.g. backend or tests" }, "scope": { "type": "array", "items": { "type": "string" }, "description": "paths this task may write, e.g. src/api/**; write and edit outside them are refused" }, "model": { "type": "string" }, "effort": { "type": "string" }, "timeout": { "type": "integer" }, "background": { "type": "boolean" }, "action": { "type": "string", "enum": ["list", "files", "wait", "collect", "stop", "message"] }, "id": { "type": "string" }, "ids": { "type": "array", "items": { "type": "string" } }, "wait": { "type": "integer" }, "to": { "type": "string" }, "text": { "type": "string" } }), &[]),
        def("chain", "Run a chain of agents defined in .jarvis/chains/<name>.chain.md (for example 4r-review). Each step runs as a subagent against the same frozen tree and writes its report under ~/.jarvis/estado/<project>/reports/<name>/, never inside the project. chain: name (default 4r-review); tree: the review tree given to every step; output_dir, timeout, model and effort are optional. The controller owns every review decision: steps only produce evidence and never commit, publish or deliver.", json!({ "chain": { "type": "string", "description": "name of a .chain.md in .jarvis/chains" }, "tree": { "type": "string", "description": "frozen initial review tree passed to every step" }, "output_dir": { "type": "string" }, "timeout": { "type": "integer" }, "model": { "type": "string" }, "effort": { "type": "string" } }), &["tree"]),
        def("message", "Send a structured message to another agent: to is the id or the name of a live background subagent, \"lider\" for the orchestrator, a teammate name when team mode is on, or \"todos\" to broadcast a rule change. Use it only to request data, hand off work or report results: no greetings or thanks. After three exchanges with the same agent, escalate to lider. {\"action\":\"inbox\"} returns the messages waiting for you.", json!({ "to": { "type": "string" }, "text": { "type": "string" }, "action": { "type": "string", "enum": ["send", "inbox"] } }), &[]),
        def("codemode", "Run a JavaScript script (async function body: top-level await and return work) that calls ANY tool of this session and returns only what matters. Every tool is a method of tools: the built-ins (tools.read({path}), tools.bash({command}), tools.subagent({...})) and every MCP server configured in .jarvis/mcp.json, named mcp__<server>__<tool> exactly as you see it, e.g. tools[\"mcp__roblox-studio__screen_capture\"]({...}) or tools.mcp__roblox_studio__screen_capture({...}) (- and . written as _). Each call resolves to the tool text; a failed call rejects with an Error, so use Promise.allSettled to keep the good results. Use loops, Promise.all for parallel calls and filter large results inside the script: only text(v), return v, image(v) and console.* reach the model. Globals: text(v), image(dataUrlOrBlock) (saves the image to a temp file and reports its path), console.log/info/warn/error/debug, exit(), await store(key, value), await load(key), ALL_TOOLS, await searchTools(query, {limit, namespace}), await describeTool(name) (returns {name, description, declaration}; declaration is the TypeScript signature as a string) and await describeNamespace(name) (returns {name, description, tools}). Inside a script subagent launches never block: they return the ids at once and the agents keep running in the background, delivering their reports to you later. An optional first line // @options: {\"max_output_tokens\": 10000, \"timeout_ms\": 60000} sets limits. Output starts with \"Script completed\" or \"Script failed\" and the wall time. Cannot be nested.", json!({ "script": { "type": "string" }, "timeout": { "type": "integer" } }), &["script"]),
    ])
}

/// Archivo que marca que el modo orquestador esta activo en la sesion de Real con ese pid (lo crea /orquestador).
pub fn orch_flag_path(key: &str) -> PathBuf {
    let h = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(h)
        .join(".jarvis")
        .join(format!("orchestrator-{key}.flag"))
}

/// Modo orquestador (full delegation): el orquestador no lee, ni edita, ni ejecuta nada por su
/// cuenta. Solo delega en subagentes (subagent y team_*), lleva su lista (todo) y reporta.
/// Los subagentes (JARVIS_SUBAGENT) no se bloquean: son los que hacen el trabajo.
/// codemode se permite porque en modo solo-codemode es el unico camino para lanzar subagentes;
/// las herramientas que llama por dentro pasan igualmente por orch_blocked.
fn orch_allowed(name: &str) -> bool {
    orch_reads(name)
        || name == "subagent"
        || name == "message"
        || name == "chain"
        || name == "todo"
        || name == "think"
        || name == "team_wait"
        || name == "codemode"
        || crate::team::is_team_tool(name)
}

/// Lecturas que el orquestador conserva: le sirven para enrutar (ver dónde está algo antes de
/// repartirlo) y para comprobar un resultado. Las mutaciones no: esas van siempre a un escritor.
fn orch_reads(name: &str) -> bool {
    matches!(
        name,
        "read" | "list" | "glob" | "grep" | "webfetch" | "memory" | "job" | "estilo"
    )
}

/// El modo orquestador esta activo en esta sesion: lo marca un archivo por pid, que escribe la
/// propia sesion de Real (a mano con /orquestador o al aplicar un perfil). El servidor MCP lo lee
/// en cada momento, asi que el cambio entra al instante y sin reiniciar.
pub fn orch_active() -> bool {
    if std::env::var_os("JARVIS_SUBAGENT").is_some() {
        return false;
    }
    let Ok(key) = std::env::var("JARVIS_ORCH_KEY") else {
        return false;
    };
    orch_flag_path(&key).exists()
}

fn orch_blocked(name: &str) -> bool {
    !orch_allowed(name) && orch_active()
}

fn requires_todo(name: &str, args: &Value) -> bool {
    if std::env::var_os("JARVIS_SUBAGENT").is_some() {
        return false;
    }
    match name {
        "write" | "edit" | "bash" | "codemode" | "harness" | "skill" | "chain" => true,
        "desktop" => !crate::desktop::observes(args),
        "subagent" => {
            let reads = |v: &Value| {
                let kind = v["agent"]
                    .as_str()
                    .or_else(|| args["agent"].as_str())
                    .unwrap_or("general");
                // Un agente desconocido no exige plan: asi llega al error que dice cuales existen.
                crate::subagent::profile(kind).is_none_or(|(_, readonly)| readonly)
            };
            if !args["action"].is_null() {
                false
            } else if let Some(tasks) = args["tasks"].as_array() {
                !tasks.iter().all(reads)
            } else {
                !reads(args)
            }
        }
        "team_spawn" => !matches!(
            args["role"].as_str().unwrap_or("general"),
            "explore" | "review"
        ),
        _ => false,
    }
}

pub fn run_tool(name: &str, a: &Value) -> Result<String, String> {
    if orch_blocked(name) {
        return Err(format!("{name} bloqueado: modo orquestador (full delegation). No lees, ni editas, ni ejecutas nada: delega esto en un subagente con la herramienta subagent."));
    }
    if crate::codemode::only_mode() && !crate::codemode::visible(name) {
        return Err(format!(
            "{name} no esta disponible: modo solo-codemode. Hazlo dentro de codemode con tools.{name}({{...}})."
        ));
    }
    if std::env::var("JARVIS_READONLY").is_ok() && HIDDEN_RO.contains(&name) {
        return Err(format!(
            "{name} no esta disponible: este subagente es de solo lectura"
        ));
    }
    if requires_todo(name, a) {
        if let Ok(key) = std::env::var("JARVIS_ORCH_KEY") {
            crate::tasklist::ensure_planned(&key)?;
        }
    }
    match name {
        "read" => t_read(a),
        "write" => t_write(a),
        "edit" => t_edit(a),
        "list" => t_list(a),
        "glob" => t_glob(a),
        "grep" => t_grep(a),
        "bash" => t_bash(a),
        "todo" => t_todo(a),
        "think" => t_think(a),
        "webfetch" => t_webfetch(a),
        "memory" => crate::ext::t_memory(a),
        "job" => crate::jobs::run(a),
        "skill" => crate::ext::t_skill(a),
        "estilo" => crate::ext::t_estilo(a),
        "harness" => crate::harness::run(a),
        "subagent" => crate::subagent::run(a),
        "chain" => crate::chain::run(a),
        "desktop" => crate::desktop::run(a),
        "message" => {
            let from = std::env::var("JARVIS_SUB_ID")
                .or_else(|_| std::env::var("JARVIS_TEAM_MEMBER"))
                .unwrap_or_else(|_| "lider".to_string());
            if a["action"].as_str() == Some("inbox") {
                let msgs = if from == "lider" {
                    crate::subagent::take_lead_messages()
                } else {
                    crate::subagent::take_messages(&from)
                };
                return Ok(if msgs.is_empty() {
                    "sin mensajes pendientes".to_string()
                } else {
                    msgs.iter()
                        .map(|(w, t)| format!("From {w}:\n{t}"))
                        .collect::<Vec<String>>()
                        .join("\n\n")
                });
            }
            let to = s(a, "to")?;
            let text = s(a, "text")?;
            match crate::subagent::send_message(to, &from, text) {
                Ok(t) => Ok(t),
                Err(e) => {
                    let team = std::env::var("JARVIS_TEAM").unwrap_or_default();
                    if !team.is_empty() {
                        crate::team::post(&team, &from, to, text)
                            .map(|_| format!("mensaje entregado a {to} (equipo)"))
                            .map_err(|_| e)
                    } else {
                        Err(e)
                    }
                }
            }
        }
        "codemode" => t_codemode(a),
        n if crate::team::is_team_tool(n) => crate::team::run_tool(n, a),
        _ => crate::harness::run_custom(name, a)
            .unwrap_or_else(|| Err(format!("herramienta desconocida: {name}"))),
    }
}

pub(crate) fn trunc(s: String) -> String {
    if s.len() <= MAX_OUT {
        return s;
    }
    let mut end = MAX_OUT;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... [recortado: {} de {} bytes]",
        &s[..end],
        end,
        s.len()
    )
}

fn s<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a[k].as_str().ok_or_else(|| format!("falta '{k}'"))
}

fn path_or(a: &Value, k: &str, d: &str) -> PathBuf {
    PathBuf::from(a[k].as_str().unwrap_or(d))
}

fn t_read(a: &Value) -> Result<String, String> {
    let mut r = t_read0(a)?;
    if let Some(p) = a["path"].as_str() {
        r.push_str(&crate::check::note(Path::new(p), false));
    }
    Ok(r)
}

pub(crate) fn t_read0(a: &Value) -> Result<String, String> {
    let p = PathBuf::from(s(a, "path")?);
    let bytes = fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let off = a["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let lim = a["limit"].as_u64().unwrap_or(2000) as usize;
    let mut o = String::new();
    for (i, l) in text.lines().enumerate().skip(off - 1).take(lim) {
        o.push_str(&format!("{:>5}\t{}\n", i + 1, l));
    }
    if o.is_empty() {
        o.push_str("(sin contenido en ese rango)");
    }
    Ok(o)
}

fn t_write(a: &Value) -> Result<String, String> {
    let mut r = t_write0(a)?;
    if let Some(p) = a["path"].as_str() {
        r.push_str(&crate::check::note(Path::new(p), true));
    }
    Ok(r)
}

pub(crate) fn t_write0(a: &Value) -> Result<String, String> {
    let p = PathBuf::from(s(a, "path")?);
    let c = s(a, "content")?;
    crate::claims::claim(&p)?;
    crate::snapshot::record(&p);
    if let Some(par) = p.parent() {
        if !par.as_os_str().is_empty() {
            fs::create_dir_all(par).map_err(|e| e.to_string())?;
        }
    }
    fs::write(&p, c).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(format!("escrito {} ({} bytes)", p.display(), c.len()))
}

fn t_edit(a: &Value) -> Result<String, String> {
    let mut r = t_edit0(a)?;
    if let Some(p) = a["path"].as_str() {
        r.push_str(&crate::check::note(Path::new(p), true));
    }
    Ok(r)
}

pub(crate) fn t_edit0(a: &Value) -> Result<String, String> {
    let p = PathBuf::from(s(a, "path")?);
    crate::claims::claim(&p)?;
    crate::snapshot::record(&p);
    let raw = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let crlf = raw.contains("\r\n");
    let text = raw.replace("\r\n", "\n");
    let old = s(a, "old_text")?.replace("\r\n", "\n");
    let new = s(a, "new_text")?.replace("\r\n", "\n");
    if old.is_empty() {
        return Err("old_text esta vacio".to_string());
    }
    let n = text.matches(old.as_str()).count();
    if n == 0 {
        return Err("old_text no aparece en el archivo".to_string());
    }
    let all = a["replace_all"].as_bool().unwrap_or(false);
    if n > 1 && !all {
        return Err(format!(
            "old_text aparece {n} veces; agrega contexto o usa replace_all"
        ));
    }
    let out = if all {
        text.replace(&old, &new)
    } else {
        text.replacen(&old, &new, 1)
    };
    let out = if crlf { out.replace('\n', "\r\n") } else { out };
    fs::write(&p, out).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(format!(
        "editado {} ({} cambio(s))",
        p.display(),
        if all { n } else { 1 }
    ))
}

pub(crate) fn t_list(a: &Value) -> Result<String, String> {
    let p = path_or(a, "path", ".");
    let rd = fs::read_dir(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut items: Vec<(bool, String)> = rd
        .filter_map(|e| e.ok())
        .map(|e| {
            (
                e.path().is_dir(),
                e.file_name().to_string_lossy().to_string(),
            )
        })
        .collect();
    items.sort_by(|x, y| {
        y.0.cmp(&x.0)
            .then(x.1.to_lowercase().cmp(&y.1.to_lowercase()))
    });
    let lines: Vec<String> = items
        .iter()
        .map(|(d, n)| if *d { format!("{n}/") } else { n.clone() })
        .collect();
    Ok(if lines.is_empty() {
        "(vacio)".to_string()
    } else {
        lines.join("\n")
    })
}

fn walk(base: &Path, files: &mut Vec<PathBuf>, cap: usize) {
    let Ok(rd) = fs::read_dir(base) else { return };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if files.len() >= cap {
            return;
        }
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            walk(&path, files, cap);
        } else if ft.is_file() {
            files.push(path);
        }
    }
}

fn rel(base: &Path, p: &Path) -> String {
    p.strip_prefix(base)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn gm(p: &[char], t: &[char]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p.len() >= 2 && p[0] == '*' && p[1] == '*' {
        let mut rest = &p[2..];
        if !rest.is_empty() && rest[0] == '/' {
            rest = &rest[1..];
        }
        return (0..=t.len()).any(|i| gm(rest, &t[i..]));
    }
    match p[0] {
        '*' => {
            let mut i = 0;
            loop {
                if gm(&p[1..], &t[i..]) {
                    return true;
                }
                if i >= t.len() || t[i] == '/' {
                    return false;
                }
                i += 1;
            }
        }
        '?' => !t.is_empty() && t[0] != '/' && gm(&p[1..], &t[1..]),
        c => !t.is_empty() && t[0] == c && gm(&p[1..], &t[1..]),
    }
}

fn glob_chars(g: &str) -> Vec<char> {
    let g = g.trim_start_matches("./");
    if g.contains('/') {
        g.chars().collect()
    } else {
        format!("**/{g}").chars().collect()
    }
}

pub(crate) fn t_glob(a: &Value) -> Result<String, String> {
    let pc = glob_chars(s(a, "pattern")?);
    let base = path_or(a, "path", ".");
    let mut files = Vec::new();
    walk(&base, &mut files, 50_000);
    let hits: Vec<String> = files
        .iter()
        .map(|f| rel(&base, f))
        .filter(|r| gm(&pc, &r.chars().collect::<Vec<char>>()))
        .take(500)
        .collect();
    Ok(if hits.is_empty() {
        "sin resultados".to_string()
    } else {
        hits.join("\n")
    })
}

pub(crate) fn t_grep(a: &Value) -> Result<String, String> {
    let re = RegexBuilder::new(s(a, "pattern")?)
        .case_insensitive(a["ignore_case"].as_bool().unwrap_or(false))
        .build()
        .map_err(|e| format!("regex invalida: {e}"))?;
    let base = path_or(a, "path", ".");
    let limit = a["limit"].as_u64().unwrap_or(100) as usize;
    let gl = a["glob"].as_str().map(glob_chars);
    let mut files = Vec::new();
    let root = if base.is_file() {
        files.push(base.clone());
        base.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        walk(&base, &mut files, 50_000);
        base.clone()
    };
    let mut out: Vec<String> = Vec::new();
    for f in files {
        if out.len() >= limit {
            break;
        }
        let r = rel(&root, &f);
        if let Some(g) = &gl {
            if !gm(g, &r.chars().collect::<Vec<char>>()) {
                continue;
            }
        }
        let Ok(meta) = fs::metadata(&f) else { continue };
        if meta.len() > 2_000_000 {
            continue;
        }
        let Ok(bytes) = fs::read(&f) else { continue };
        if bytes[..bytes.len().min(2000)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (i, l) in text.lines().enumerate() {
            if re.is_match(l) {
                let l: String = l.chars().take(300).collect();
                out.push(format!("{r}:{}: {l}", i + 1));
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(if out.is_empty() {
        "sin resultados".to_string()
    } else {
        out.join("\n")
    })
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

fn run_capture(cmd: Command, timeout: Duration) -> Result<(String, Option<i32>, bool), String> {
    run_feed(cmd, timeout, None)
}

pub(crate) fn run_feed(
    mut cmd: Command,
    timeout: Duration,
    input: Option<&str>,
) -> Result<(String, Option<i32>, bool), String> {
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    if let Some(o) = child.stdout.take() {
        pump(o, buf.clone());
    }
    if let Some(e) = child.stderr.take() {
        pump(e, buf.clone());
    }
    if let (Some(text), Some(mut w)) = (input, child.stdin.take()) {
        if let Err(e) = w.write_all(text.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("no pude escribir en stdin: {e}"));
        }
    }
    let start = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if cancel_requested() {
            // Esc del usuario: se para el arbol entero (comando, node, puente y servidores MCP)
            // en vez de dejar la sesion ocupada hasta el plazo.
            crate::mcpc::kill_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            cancelled = true;
            break None;
        }
        if start.elapsed() > timeout {
            // Con node/codemode el proceso lanza el puente y los servidores MCP: hay que matar el arbol.
            crate::mcpc::kill_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break None;
        }
        thread::sleep(Duration::from_millis(30));
    };
    thread::sleep(Duration::from_millis(100));
    let mut out = match buf.lock() {
        Ok(g) => String::from_utf8_lossy(&g).to_string(),
        Err(_) => String::new(),
    };
    if cancelled {
        out.push_str("\n[cancelado por el usuario (Esc)]");
    }
    Ok((out, status.and_then(|st| st.code()), timed_out))
}

/// Anade los binarios de busqueda de gentle-shell (rg, fd) al PATH de cada bash.
/// Se buscan en .jarvis/bin del proyecto y del usuario, sin tocar el PATH de la sesion.
pub(crate) fn with_bin_path(cmd: &mut Command) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    // Los binarios viajan en el exe; se extraen a ~/.jarvis/bin antes de cualquier bash.
    if let Some(p) = crate::assets::ensure_bins() {
        dirs.push(p);
    }
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join(".jarvis").join("bin");
        if p.is_dir() {
            dirs.push(p);
        }
    }
    if dirs.is_empty() {
        return;
    }
    if let Some(cur) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&cur));
    }
    if let Ok(p) = std::env::join_paths(dirs) {
        cmd.env("PATH", p);
    }
}

pub(crate) fn t_bash(a: &Value) -> Result<String, String> {
    if a["background"].as_bool().unwrap_or(false) {
        return crate::jobs::start(a);
    }
    // Algunos modelos mandan el comando con otro nombre (cmd, script, comando): se aceptan todos
    // en vez de fallar por el nombre del campo.
    let c = ["command", "cmd", "script", "comando", "run", "input"]
        .iter()
        .find_map(|k| a[*k].as_str().filter(|v| !v.trim().is_empty()))
        .map(String::from)
        .ok_or_else(|| {
            let keys: Vec<&str> = a
                .as_object()
                .map(|o| o.keys().map(String::as_str).collect())
                .unwrap_or_default();
            format!("falta 'command' (recibi: {})", keys.join(", "))
        })?;
    let secs = a["timeout"].as_u64().unwrap_or(120).min(1800);
    #[cfg(windows)]
    let mut cmd = {
        let mut x = Command::new("cmd");
        x.arg("/C").raw_arg(format!("\"chcp 65001>nul & {c}\""));
        x
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut x = Command::new("sh");
        x.arg("-c").arg(c);
        x
    };
    if let Some(d) = a["cwd"].as_str() {
        cmd.current_dir(d);
    }
    with_bin_path(&mut cmd);
    let (mut o, code, to) = run_capture(cmd, Duration::from_secs(secs))?;
    if to {
        o.push_str(&format!("\n[timeout tras {secs} s]"));
    } else {
        o.push_str(&format!(
            "\n[exit {}]",
            code.map(|c| c.to_string())
                .unwrap_or_else(|| "?".to_string())
        ));
    }
    Ok(o)
}

/// Rasca privada de razonamiento: no toca nada, solo valida que el modelo escribio algo.
fn t_think(a: &Value) -> Result<String, String> {
    let t = s(a, "thought")?;
    if t.trim().is_empty() {
        return Err("thought vacio: escribe ahi tu razonamiento".to_string());
    }
    Ok("ok".to_string())
}

fn t_todo(a: &Value) -> Result<String, String> {
    let values = a["todos"].as_array().ok_or("falta 'todos'")?;
    let items = if let Ok(key) = std::env::var("JARVIS_ORCH_KEY") {
        crate::tasklist::update(&key, values)?
    } else {
        values
            .iter()
            .map(|value| crate::tasklist::Item {
                content: value["content"].as_str().unwrap_or("").to_string(),
                status: value["status"].as_str().unwrap_or("pending").to_string(),
            })
            .collect()
    };
    let done = items
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    let mut out = format!("Tareas: {done}/{} completadas\n", items.len());
    for item in items {
        let mark = match item.status.as_str() {
            "completed" => "[x]",
            "in_progress" => "[~]",
            "review" => "[?]",
            _ => "[ ]",
        };
        out.push_str(&format!("{mark} {}\n", item.content));
    }
    Ok(out)
}

fn strip_html(h: &str) -> String {
    let lower = h.to_ascii_lowercase();
    let mut out = String::new();
    let mut i = 0;
    let mut in_tag = false;
    while i < h.len() {
        if !in_tag {
            let mut skipped = false;
            for (open, close) in [("<script", "</script>"), ("<style", "</style>")] {
                if lower[i..].starts_with(open) {
                    match lower[i..].find(close) {
                        Some(k) => i += k + close.len(),
                        None => i = h.len(),
                    }
                    skipped = true;
                    break;
                }
            }
            if skipped {
                continue;
            }
        }
        let Some(c) = h[i..].chars().next() else {
            break;
        };
        if c == '<' {
            in_tag = true;
        } else if c == '>' && in_tag {
            in_tag = false;
            out.push('\n');
        } else if !in_tag {
            out.push(c);
        }
        i += c.len_utf8();
    }
    out.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn t_webfetch(a: &Value) -> Result<String, String> {
    let url = s(a, "url")?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("la url debe empezar con http:// o https://".to_string());
    }
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sL",
        "--max-time",
        "30",
        "-A",
        "Mozilla/5.0 jarvis-code",
        url,
    ]);
    let (out, code, _) = run_capture(cmd, Duration::from_secs(40))?;
    if code != Some(0) {
        return Err(format!("curl fallo ({code:?}): {out}"));
    }
    Ok(if out.trim_start().starts_with('<') {
        strip_html(&out)
    } else {
        out
    })
}

fn t_codemode(a: &Value) -> Result<String, String> {
    if std::env::var("JARVIS_IN_CODEMODE").is_ok() {
        return Err("codemode no se puede anidar".to_string());
    }
    let script = s(a, "script")?;
    let (code, max_tokens, timeout_ms) = parse_script(script)?;
    // Tope duro: un script no puede dejar la sesion ocupada media hora. Esc lo para igualmente.
    let secs = timeout_ms
        .map(|ms| (ms / 1000).max(1))
        .unwrap_or_else(|| a["timeout"].as_u64().unwrap_or(120).min(900))
        .min(900);
    // ALL_TOOLS/searchTools/describe* necesitan el catalogo (conecta los servidores MCP); el resto
    // de scripts no lo paga.
    let need = [
        "ALL_TOOLS",
        "searchTools",
        "describeTool",
        "describeNamespace",
    ]
    .iter()
    .any(|k| code.contains(k));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_json = serde_json::to_string(&exe.display().to_string()).map_err(|e| e.to_string())?;
    let code_json = serde_json::to_string(&code).map_err(|e| e.to_string())?;
    let src = PRELUDE
        .replace("__EXE__", &exe_json)
        .replace("__NEED_CATALOG__", if need { "true" } else { "false" })
        .replace("__CODE_JSON__", &code_json);
    let file = std::env::temp_dir().join(format!("jarvis-codemode-{}.js", std::process::id()));
    fs::write(&file, src).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("node");
    cmd.arg(&file).env("JARVIS_IN_CODEMODE", "1");
    let res = run_capture(cmd, Duration::from_secs(secs));
    let _ = fs::remove_file(&file);
    let (mut o, code, to) = res.map_err(|e| format!("no pude ejecutar node: {e}"))?;
    if to {
        o.push_str(&format!("\n[timeout tras {secs} s]"));
    } else if code != Some(0) {
        o.push_str(&format!(
            "\n[exit {}]",
            code.map(|c| c.to_string())
                .unwrap_or_else(|| "?".to_string())
        ));
    }
    Ok(cap_output(o, max_tokens))
}

/// Separa la primera linea `// @options: {...}` del script y devuelve el codigo, el limite de
/// salida y el plazo. Una linea de opciones en cualquier otro sitio es un error.
fn parse_script(script: &str) -> Result<(String, usize, Option<u64>), String> {
    let mut max = 10_000usize;
    let mut timeout = None;
    let mut code = script.to_string();
    let (first, rest) = match script.split_once('\n') {
        Some((f, r)) => (f, Some(r)),
        None => (script, None),
    };
    if let Some(opts) = first.trim().strip_prefix("// @options:") {
        let v: Value = serde_json::from_str(opts.trim())
            .map_err(|e| format!("@options no es JSON válido: {e}"))?;
        if let Some(n) = v["max_output_tokens"].as_u64() {
            max = n as usize;
        }
        timeout = v["timeout_ms"].as_u64().filter(|ms| *ms > 0);
        code = rest.unwrap_or("").to_string();
    }
    if code
        .lines()
        .any(|l| l.trim_start().starts_with("// @options:"))
    {
        return Err("la línea // @options: solo puede ir al principio del script".to_string());
    }
    Ok((code, max.clamp(100, 1_000_000), timeout))
}

/// Recorta la salida a max_output_tokens (a 4 caracteres por token) y guarda la completa en un
/// fichero temporal, como pi: se conserva el principio y el final.
fn cap_output(s: String, max_tokens: usize) -> String {
    let max = max_tokens.saturating_mul(4).max(4_000);
    if s.len() <= max {
        return s;
    }
    let file = std::env::temp_dir().join(format!("jarvis-codemode-out-{}.txt", std::process::id()));
    if fs::write(&file, &s).is_err() {
        return s;
    }
    let half = max / 2;
    let mut a = half;
    while !s.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = s.len().saturating_sub(half);
    while !s.is_char_boundary(b) {
        b += 1;
    }
    format!(
        "{}\n\n[... salida recortada ({} bytes); completa en {} ...]\n\n{}",
        &s[..a],
        s.len(),
        file.display(),
        &s[b..]
    )
}

pub fn catalog() -> Vec<(String, String)> {
    tool_defs()
        .as_array()
        .map(|a| {
            a.iter()
                .map(|t| {
                    (
                        t["name"].as_str().unwrap_or("").to_string(),
                        t["description"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(70)
                            .collect::<String>(),
                    )
                })
                .collect::<Vec<(String, String)>>()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn think_es_rasca_privada_sin_efectos() {
        let names: Vec<String> = tool_defs()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        assert!(names.contains(&"think".to_string()));
        assert_eq!(
            run_tool("think", &json!({ "thought": "plan: primero leer src" })),
            Ok("ok".to_string())
        );
        assert!(run_tool("think", &json!({ "thought": "   " })).is_err());
        assert!(run_tool("think", &json!({})).is_err());
        // el orquestador tambien puede pensar: no es una herramienta que toque nada
        assert!(orch_allowed("think"));
    }

    #[test]
    fn desktop_pide_plan_solo_al_actuar_y_no_lo_ven_los_de_solo_lectura() {
        assert!(requires_todo(
            "desktop",
            &json!({ "args": ["click", "@s1:e2"] })
        ));
        assert!(!requires_todo(
            "desktop",
            &json!({ "args": ["snapshot", "-i"] })
        ));
        assert!(HIDDEN_RO.contains(&"desktop"));
        assert!(!orch_allowed("desktop"));
    }

    #[test]
    fn el_orquestador_permite_delegar_todo_y_codemode() {
        // codemode es el unico camino para lanzar subagentes en modo solo-codemode; lo que
        // ejecuta por dentro vuelve a pasar por orch_blocked, asi que sigue bloqueado.
        for n in [
            "subagent",
            "message",
            "chain",
            "todo",
            "codemode",
            "team_spawn",
            "team_message",
        ] {
            assert!(
                orch_allowed(n),
                "{n} deberia estar permitido en orquestador"
            );
        }
        // Las lecturas sí: sirven para enrutar y comprobar (como en gentle-shell).
        for n in ["read", "list", "glob", "grep", "webfetch"] {
            assert!(
                orch_allowed(n),
                "{n} deberia estar permitido en orquestador"
            );
        }
        // Las mutaciones no: van siempre a un escritor.
        for n in ["write", "edit", "bash", "harness", "desktop", "chain_edit"] {
            assert!(
                !orch_allowed(n),
                "{n} no deberia estar permitido en orquestador"
            );
        }
    }

    #[test]
    fn la_marca_de_cancelacion_se_escribe_y_se_borra() {
        let key = format!("prueba-cancel-{}", std::process::id());
        set_cancel(&key, true);
        assert!(cancel_flag_path(&key).exists());
        set_cancel(&key, false);
        assert!(!cancel_flag_path(&key).exists());
        set_cancel(&key, false);
    }

    #[test]
    fn script_without_options_keeps_its_code() {
        let (code, max, timeout) = parse_script("return 1 + 1;").unwrap();
        assert_eq!(code, "return 1 + 1;");
        assert_eq!(max, 10_000);
        assert_eq!(timeout, None);
    }

    #[test]
    fn options_line_sets_limits_and_is_removed_from_the_code() {
        let (code, max, timeout) = parse_script(
            "// @options: {\"max_output_tokens\": 2000, \"timeout_ms\": 5000}\nreturn 1;",
        )
        .unwrap();
        assert_eq!(code, "return 1;");
        assert_eq!(max, 2_000);
        assert_eq!(timeout, Some(5_000));
    }

    #[test]
    fn options_out_of_the_first_line_are_rejected() {
        let err = parse_script("const a = 1;\n// @options: {}\n").unwrap_err();
        assert!(err.contains("solo puede ir al principio"), "{err}");
    }

    #[test]
    fn broken_options_are_rejected_with_the_json_error() {
        let err = parse_script("// @options: {nope}\nreturn 1;").unwrap_err();
        assert!(err.contains("@options no es JSON válido"), "{err}");
    }

    #[test]
    fn output_limit_is_clamped_to_a_sane_range() {
        let (_, max, _) = parse_script("// @options: {\"max_output_tokens\": 0}\n1;").unwrap();
        assert_eq!(max, 100);
        let (_, max, _) =
            parse_script("// @options: {\"max_output_tokens\": 99999999}\n1;").unwrap();
        assert_eq!(max, 1_000_000);
        let (_, _, timeout) = parse_script("// @options: {\"timeout_ms\": 0}\n1;").unwrap();
        assert_eq!(timeout, None);
    }

    #[test]
    fn short_output_is_not_touched() {
        assert_eq!(cap_output("hola".to_string(), 10_000), "hola");
    }

    #[test]
    fn long_output_keeps_start_and_end_and_points_to_the_full_file() {
        let head = "PRINCIPIO";
        let tail = "FINAL";
        let body = "x".repeat(200_000);
        let full = format!("{head}{body}{tail}");
        let out = cap_output(full.clone(), 100);
        assert!(out.len() < full.len());
        assert!(out.starts_with(head));
        assert!(out.ends_with(tail));
        assert!(out.contains("salida recortada"));
        assert!(out.contains("jarvis-codemode-out-"));
    }

    #[test]
    fn codemode_def_documents_mcp_tools_and_forbids_nesting() {
        let defs = tool_defs();
        let def = defs
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "codemode")
            .expect("codemode definida");
        let d = def["description"].as_str().unwrap();
        assert!(d.contains("mcp__<server>__<tool>"), "{d}");
        assert!(d.contains("ALL_TOOLS"), "{d}");
        assert!(d.contains("Cannot be nested"), "{d}");
        assert!(d.contains("{name, description, declaration}"), "{d}");
    }

    #[test]
    fn catalog_lists_jarvis_tools_with_short_descriptions() {
        let cat = catalog();
        assert!(cat.iter().any(|(n, _)| n == "read"));
        assert!(cat.iter().any(|(n, _)| n == "codemode"));
        assert!(cat.iter().all(|(_, d)| d.chars().count() <= 70));
    }
}
