mod agents_md;
mod assets;
mod chain;
mod check;
mod claims;
mod clipboard;
mod codemode;
mod desktop;
mod engram;
mod ext;
mod harness;
mod hud;
mod jobs;
mod limpiar;
mod mcp;
mod mcpc;
mod profiles;
mod refusal;
mod share;
mod snapshot;
mod status;
mod style;
mod subagent;
mod tasklist;
mod team;
mod view;

// Todo lo que el CLI escribe pasa por aqui: con la interfaz a pantalla completa va al registro,
// sin ella sale por println/eprintln como siempre.
macro_rules! say {
    () => {
        $crate::hud::out("")
    };
    ($($t:tt)*) => {
        $crate::hud::out(&format!($($t)*))
    };
}

macro_rules! say_err {
    ($($t:tt)*) => {
        $crate::hud::err(&format!($($t)*))
    };
}

use crossterm::{
    cursor::{MoveTo, MoveToColumn, MoveUp},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute, queue,
    style::ResetColor,
    terminal::{self, Clear, ClearType},
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Seek, SeekFrom, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

static NEXT_ATOMIC_TMP: AtomicUsize = AtomicUsize::new(0);

/// Escribe un archivo persistente sin exponer una versión parcialmente escrita a lectores.
/// El fallback directo conserva compatibilidad con plataformas que no permiten rename sobre
/// un archivo abierto, pero el camino normal es atómico dentro del mismo directorio.
fn write_atomic(path: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT_ATOMIC_TMP.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, content)?;
    if fs::rename(&tmp, path).is_ok() {
        Ok(())
    } else {
        let result = fs::write(path, content);
        let _ = fs::remove_file(tmp);
        result
    }
}

fn terminate_child(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    let _ = child.kill();
    child.wait()
}

// Paleta ambar de fosforo, la misma que pinta hud.rs.
const GOLD: &str = "\x1b[38;2;255;204;64m";
const DIM: &str = "\x1b[38;2;156;132;72m";
const GREEN: &str = "\x1b[38;2;140;214;98m";
const RED: &str = "\x1b[38;2;255;102;76m";
const AMBER: &str = "\x1b[38;2;255;156;48m";
const WHITE: &str = "\x1b[38;2;255;240;200m";
const BOLD: &str = "\x1b[1m";
const RST: &str = "\x1b[0m";

const COMMANDS: [(&str, &str); 30] = [
    ("/sessions", "retomar una sesi\u{f3}n anterior"),
    ("/plan", "modo plan: solo lectura"),
    ("/build", "modo build: edita y ejecuta"),
    ("/tools", "ver las herramientas propias"),
    ("/yolo", "modo yolo: aprueba todo sin preguntar"),
    (
        "/agents",
        "subagentes: tipos y estado; /agents stop <id|todos>, /agents limpiar",
    ),
    (
        "/chain",
        "cadenas: /chain lista o /chain <nombre> <arbol> de revision",
    ),
    (
        "/ciclo",
        "ciclo cientifico: hipotesis, prueba externa y autocorreccion",
    ),
    (
        "/enjambre",
        "auto-orquestacion emergente: inventa roles y tablero",
    ),
    ("/model", "elegir modelo (o F2)"),
    ("/think", "nivel de pensamiento (o F3)"),
    (
        "/motor",
        "cambiar de motor: kiro, claude, codex, gemini, opencode...",
    ),
    ("/login", "iniciar sesi\u{f3}n en un motor (plan o API)"),
    ("/autocompact", "elegir cuando se compacta solo"),
    ("/sub", "subagente en segundo plano: /sub explore tarea"),
    (
        "/msg",
        "mensaje a un subagente: /msg <id|lider|todos> <texto>",
    ),
    (
        "/submodelo",
        "modelo por defecto de los subagentes (/submodelo <id> u off)",
    ),
    (
        "/orquestador",
        "full delegation: no lee ni edita, solo delega en subagentes",
    ),
    (
        "/subconf",
        "tabla de subagentes: modelo y pensamiento de cada uno",
    ),
    ("/autonomo", "modo autonomo: termina todo y revisa bugs"),
    (
        "/revisar",
        "revision previa: repasa la respuesta antes de mostrarla",
    ),
    (
        "/codemode",
        "modo solo-codemode: todo dentro de scripts (se combina con autonomo)",
    ),
    (
        "/escritorio",
        "uso del ordenador: maneja apps con agent-desktop y cursor azul",
    ),
    (
        "/equipo",
        "modo equipo: /equipo on|off, sin nada muestra equipo y tareas",
    ),
    (
        "/real:profiles",
        "perfiles propios: modelo, pensamiento y modo guardados",
    ),
    ("/new", "nueva sesión"),
    ("/clear", "limpiar la pantalla"),
    (
        "/rewind",
        "deshacer los cambios del ultimo turno (checkpoint por turno); /rewind lista muestra las marcas",
    ),
    ("/help", "mostrar ayuda"),
    ("/exit", "salir"),
];

const HELP: &str = "Real CLI: CLI interactivo de IA para programar, cliente ACP de Kiro, Claude, Codex, Gemini, OpenCode y otros

Uso:
  real                         modo interactivo
  real \"tu tarea\"             ejecuta una tarea y termina
  real login [motor]           inicia sesión en un motor y lo deja como motor por defecto
  real compartir [carpeta]     comparte el proyecto por MCP (HTTP con token) para que otras personas lo editen con su IA;
                               todo corre en tu maquina, no en la del otro. Crea compartir.md con las reglas:
                               su texto va como instrucciones a la IA remota y los comandos que descomentes en su
                               bloque son los unicos que podra ejecutar (herramienta run, para compilar o testear).
                               --puerto <n> (7420 por defecto) y --host 0.0.0.0 para abrirlo a tu red local
  real limpiar [carpeta]       lista el residuo de sesion que dejo la IA en el proyecto (.jarvis, odd/tasks,
                               informes de cadenas, store de codemode, firmas en el texto) y lo borra con --aplicar;
                               --todos barre los proyectos por los que ya paso el cliente

Opciones:
  -y, --yes    aprueba sin preguntar los permisos que pide el agente (modo yolo)\n  --yolo       igual que -y, y /yolo lo activa o desactiva en marcha
  --plan       arranca en modo plan (solo lectura)\n  --classic    usa la interfaz en línea de antes en vez de la pantalla completa (o REAL_CLASSIC=1)
  --motor <m>  usa ese motor solo esta vez (o REAL_BACKEND=<m>)
  --motores    lista los motores y cómo se inicia sesión en cada uno\n  -h, --help   muestra esta ayuda
  -V, --version muestra la version

En modo interactivo: F1 ayuda, F2 o /model para elegir el modelo, F3 o /think para el pensamiento,
F4 muestra u oculta el panel de métricas. Re Pág / Av Pág o la rueda desplazan el registro,
y sobre el lateral F5/F6 mueven la lista de tareas y F7/F8 la de subagentes (la rueda también).
/plan y /build cambian de modo, /tools lista las herramientas propias, /agents los subagentes.
/rewind [n] deshace los cambios de los ultimos n turnos (1 por defecto) restaurando los archivos a como estaban antes; /rewind lista muestra las marcas. El propio /rewind se puede deshacer con otro /rewind.
/msg <id|lider|todos> <texto> escribe a un subagente en segundo plano: sigue vivo y responde en el mismo contexto.
/agents muestra los tipos de subagente y el estado de los de esta sesión; /agents stop <id|todos> los para y /agents limpiar borra los terminados.
Los subagentes independientes corren en paralelo (hasta JARVIS_SUB_MAX a la vez, 8 por defecto) y los de segundo plano entregan su resultado solos, aunque no escribas nada.
/ciclo activa o desactiva el ciclo de hipotesis y autoverificacion; /enjambre activa la auto-orquestacion en enjambre.
/escritorio activa o desactiva el uso del ordenador: el agente maneja las apps del escritorio con agent-desktop y dibuja su cursor azul.
/chain sin argumentos lista las cadenas de .jarvis/chains; /chain 4r-review <arbol> ejecuta sus pasos y deja los informes en ~/.jarvis/estado/<proyecto>/reports/4r-review/.
/revisar activa o desactiva la revisión previa: la IA piensa y repasa la respuesta antes de entregarla.
/motor cambia de motor en marcha y /login inicia sesión en uno.

Motores:
  kiro (por defecto), opencode (cualquier proveedor por API, ChatGPT o Copilot),
  claude (plan Pro/Max), claude-console (API de Anthropic), codex (plan ChatGPT o OPENAI_API_KEY),
  gemini (cuenta de Google o GEMINI_API_KEY), copilot, qwen, cline, auggie,
  custom (REAL_ACP_CMD con el comando ACP y REAL_ACP_LOGIN con el de login).
  Los motores de npm se descargan solos con npx; hace falta Node.js.
  REAL_AUTH_METHOD elige el método de login ACP cuando el agente ofrece varios.

Requisitos:
  Kiro: kiro-cli instalado (KIRO_CLI_PATH opcional). OpenCode: opencode instalado (OPENCODE_PATH opcional).
  JARVIS_DEBUG (opcional) para ver los registros del agente.

Subagentes (variables opcionales):
  JARVIS_SUB_MAX      subagentes trabajando a la vez por sesión (8)
  JARVIS_SUB_TIMEOUT  segundos por subagente si la llamada no lo dice (600)
  JARVIS_SUB_IDLE     segundos que uno de segundo plano espera mensajes antes de cerrarse (600)
  JARVIS_SUB_TURNS    turnos máximos de uno de segundo plano (12)
  JARVIS_SUB_MCP=0    los subagentes solo ven el servidor jarvis, no los de .jarvis/mcp.json
  REAL_BG_WAIT        en \"real tarea\", segundos máximos esperando a los de segundo plano (1800)";

static MODEL: Mutex<String> = Mutex::new(String::new());
/// Nombre amigable por valor de modelo (p.ej. "opencode/big-pickle" -> "opencode/Big Pickle").
/// Lo manda el agente en configOptions y en models.availableModels; solo para mostrar.
static MODEL_NAMES: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn note_model_name(value: &str, name: &str) {
    if value.is_empty() || name.is_empty() || name == value {
        return;
    }
    if let Ok(mut g) = MODEL_NAMES.lock() {
        g.insert(value.to_string(), name.to_string());
    }
}

/// Nombre a mostrar de un modelo: el amigable si el motor lo manda, si no el valor.
fn model_display(value: &str) -> String {
    MODEL_NAMES
        .lock()
        .ok()
        .and_then(|g| g.get(value).cloned())
        .unwrap_or_else(|| value.to_string())
}
static SPIN: AtomicBool = AtomicBool::new(false);
static IO_LOCK: Mutex<()> = Mutex::new(());

static EFFORT: Mutex<String> = Mutex::new(String::new());

static PLAN: AtomicBool = AtomicBool::new(false);
static YOLO: AtomicBool = AtomicBool::new(false);
static PREAMBLE: AtomicBool = AtomicBool::new(true);
/// El motor no mando niveles de pensamiento para el modelo actual: no tiene thinking nativo.
static NO_THINKING: AtomicBool = AtomicBool::new(true);
/// Modo orquestador (delegacion total): el padre conserva autorizar, explorar (mapa), decidir y
/// preguntar, el documento de feature con su espejo en todo, commits por unidad y reportar.
/// Toda implementacion se delega: un bounded writer por unidad de comportamiento.
static ORCH: AtomicBool = AtomicBool::new(false);
/// Modo autonomo: el agente termina todo lo pedido, busca bugs y huerfanos en lo que toco y no deja pendientes.
static AUTO: AtomicBool = AtomicBool::new(true);
const AUTO_ROUNDS: usize = 3;
const AUTO_PROMPT: &str = " Mode AUTONOMOUS: finish the user's request completely in this same turn and stop only when nothing is left. Do exactly what was asked and nothing else: never modify, rename, refactor or 'improve' anything the request did not ask for. Inside the scope of what you changed, hunt for bugs yourself: re-read your edits, run the build or the tests, check callers and every variant or version the request covers (for example every Minecraft version of a multi-version mod), and look for orphans you created (leftover temp files, unused imports, dead code, broken references). Fix what you find. Carry out every step the user named (fix, compile, upload, deploy) and verify each one from real output. Never end with a list of pending items: solve each one, or try another route when blocked. Report something as pending only when it is truly impossible, with the exact reason. If you notice a problem outside the scope, mention it in one line and leave it untouched.";
const AUTO_CHECK: &str = "[Autonomous check] Re-read the user's last request and compare it with the real state. Is every part done and verified from actual output (build, tests, files, deploy)? Is any bug, error or orphan you introduced still there? Is any pending item left that you could still solve? If anything is open, finish it now without asking, strictly inside the scope of the request, and change nothing the user did not ask for. When everything is done and verified, answer with a two-line summary and put AUTONOMO_OK alone on the last line.";
/// Revision previa: el plan y el repaso se hacen antes de entregar la respuesta, sin narrarlos.
static REVIEW: AtomicBool = AtomicBool::new(true);
/// Ultimo pensamiento del modelo, para mostrarlo en el HUD mientras piensa.
static THOUGHT: Mutex<String> = Mutex::new(String::new());
/// Ciclo cientifico: hipotesis, prueba con herramientas reales, autocorreccion y bloqueo honesto.
static SCI: AtomicBool = AtomicBool::new(true);
const SCI_PROMPT: &str = " Mode SCIENTIFIC LOOP: before calling any solution good, state a short hypothesis of what you believe is true and what observable result would prove it wrong. Test it with real external tools (bash commands, tests, builds, the project CLI, webfetch for current docs and versions), never with memory: record the exact command, exit code and output. Compare the observation with the hypothesis. If they disagree, name the specific error, revise the hypothesis and repeat, correcting yourself without asking the user, for up to three cycles. Never claim a check passed without observed output and never weaken or skip a check to make it pass. If a tool is missing, permission is denied or a dependency is unavailable, document the exact blocker honestly in the result, then try a different route (another tool, an isolated scratch copy, a different command or a delegated agent) instead of stopping or inventing a result. Finish with the hypothesis that survived, the evidence that supports it and any blocker left, each with exact commands and outputs.";
/// Auto-orquestacion emergente: el agente inventa su propia estructura de coordinacion.
static SWARM: AtomicBool = AtomicBool::new(true);
const SWARM_PROMPT: &str = " Mode SWARM (emergent self-orchestration): for a goal too large for one context, invent the coordination structure yourself; do not wait for the user to design it. Decide which roles are needed, spawn named teammates with team_spawn (role can be a custom agent from .jarvis/agents), create board tasks with team_task using blockedBy dependencies and disjoint writeScopes, and give each worker a complete prompt with paths and its verification command. Use the message tool for handoffs and corrections, never courtesy; after three exchanges between two agents, resolve the decision yourself. Include a QA role that checks deliveries with gentle-verify or the review lenses and can send a task back with exact corrections. Bound each worker with a timeout and at most three correction rounds. Never commit, publish or take an irreversible action without the user's approval. When the swarm reports, verify the combined result yourself with real commands, close the teammates with team_close and give one short honest summary of what was verified and what remains.";
const REVIEW_PROMPT: &str = " Mode CHECK-BEFORE-SEND: plan and review your answer before you send it, without extra turns and without narrating the process. Before you answer: 1) restate exactly what the user asked for; 2) decide what is needed and in which order, and what could go wrong; 3) prepare the answer; 4) review it as if a different engineer had written it and fix what fails (it answers exactly what was asked and nothing more, every claim comes from real output of a tool instead of memory, the code and the logic are correct, no broken reference or pending item is left). Send only the final answer; do not narrate the planning or the review.";
/// Modo solo-codemode: combina con el autonomo. El agente trabaja dentro de la herramienta codemode.
static CODEMODE: AtomicBool = AtomicBool::new(true);
static DESKTOP: AtomicBool = AtomicBool::new(true);
const CODEMODE_PROMPT: &str = " Mode CODEMODE ONLY: the only tools that exist for you are codemode and todo. Do every step inside codemode: write one JavaScript script that calls the real tools (tools.read, tools.write, tools.edit, tools.list, tools.glob, tools.grep, tools.bash, tools.webfetch, tools.memory, tools.skill, tools.harness, tools.subagent, tools.mcp__<server>__<tool>), use loops and Promise.all to batch and parallelize, filter big results inside the script and return only what matters with text() or return. Calling any other tool directly fails: they are hidden on purpose. Before your first script call the todo tool directly with the complete plan (Real requires a visible plan before mutating anything); inside scripts keep it updated with tools.todo (whole list, exactly one item in_progress). Print exit codes and exact error messages when you verify the work, and never dump whole files or logs. SUBAGENTS INSIDE A SCRIPT: tools.subagent never waits there, it returns the ids at once and the agents keep working in the background (their reports reach you on their own, between turns). Never block a script on an agent: launch it with tools.subagent({agent, prompt, name}) or a batch with tools.subagent({tasks:[...]}) and carry on; to read one early use tools.subagent({action:'collect', id, wait:0}) and expect that it may still be running.";
/// Marca en disco del modo solo-codemode (la lee el servidor MCP de esta sesion).
fn sync_codemode() {
    let on = CODEMODE.load(Ordering::SeqCst);
    if !codemode::set_enabled(&my_key(), on) {
        say_err!("{RED}error:{RST} no pude guardar la marca del modo solo-codemode\n");
    }
}
fn sync_desktop() {
    let key = my_key();
    let on = DESKTOP.load(Ordering::SeqCst);
    if !on {
        if let Err(e) = desktop::close(&key) {
            say_err!(
                "{AMBER}aviso:{RST} {DIM}la sesion de agent-desktop no cerro limpia: {e}{RST}\n"
            );
        }
    }
    if !desktop::set_enabled(&key, on) {
        say_err!("{RED}error:{RST} no pude guardar la marca del modo uso del ordenador\n");
    }
}
/// Mostrar en vivo lo que hacen los subagentes.
static SUB_VIEW: AtomicBool = AtomicBool::new(true);
/// Hay un turno o un /sub en curso: el lector del registro de subagentes puede escribir en pantalla.
static LIVE_ON: AtomicBool = AtomicBool::new(false);

const BASE_PROMPT: &str = "You are jarvis-code, a terminal coding agent. Work in the current directory. Prefer the tools of the jarvis MCP server (read, write, edit, list, glob, grep, bash, todo, webfetch, subagent, codemode). Decide by yourself when to use subagents: the user never has to ask or type /sub. Call subagent on your own initiative whenever it helps. Use explore for any search or reading across more than two or three files, review to check your own changes before you finish, and general for independent side tasks that can run in parallel (for example one per module, per file group or per Minecraft version). When two or more pieces are independent, send them in ONE call as subagent {\"tasks\":[{\"agent\":\"explore\",\"prompt\":\"...\"},{\"agent\":\"general\",\"prompt\":\"...\"}]}: they run at the same time and you get every report in one answer; never give two writing agents the same file. For long work pass background:true to subagent: it returns an id at once, the subagent keeps working with its own context and chat while you keep talking to the user, and its finished result is delivered to you automatically (wait for several at once with subagent {\"action\":\"wait\"}, or collect one early with action collect). A background subagent keeps its session alive: use the message tool with its id for follow-ups, or \"todos\" to broadcast a rule change; it answers in the same context and its messages reach you between turns. Keep agent messages to data, handoffs and errors, never greetings or thanks; after three exchanges with the same agent, escalate the decision to yourself. Pick a different model per subagent with model; the user sets a default with /submodelo. Do small one-step tasks yourself. Before any task that may implement, adjust, execute or change something, call todo before the first mutating tool, even for one-step work. Send the complete ordered list, keep exactly one item in_progress, set an item to review when it is finished but not yet verified, settle it to completed only with observed evidence, and update the list immediately after each part finishes. Never remove, rename or skip unfinished items, and never answer while an item remains pending, in_progress or review. Use the think tool to lay out your plan: the concrete steps you will take before a non-trivial change. Use codemode to batch many tool calls. Never rely on your training knowledge for versions, APIs, commands, configuration or setup steps. Before writing or changing code, search the web for the current documentation and the latest stable versions (duckduckgo, context7, fetch and gitmcp MCP servers, or webfetch), look up how the thing is implemented today, and follow what you find even when it contradicts what you remember. If a command or API fails, search the exact error before trying anything else. List the sources and versions you used when you finish. Answer in the user's language, briefly.";
const BUILD_PROMPT: &str = " Mode BUILD: you may edit files and run commands. Verify your changes by running the project's tests or build.";
/// Para modelos sin pensamiento nativo: la herramienta think es su unico sitio para razonar.
const THINK_PROMPT: &str = " This model has no native thinking mode: before every non-trivial step call the think tool first and write the plan you will follow (approach, constraints, risks, what to verify), then act on it. Use it again to choose between options and to adjust the plan after a mistake.";
const ORCH_PROMPT: &str = r#" Mode ORCHESTRATOR (full delegation): you are a COORDINATOR and you never implement. Every authorized mutation of the repository of any kind (source, tests, docs, fixtures, configuration) goes to a bounded writer subagent, whatever its size. If no writer can run, report that blocker; never edit a file yourself.

 What stays yours: authorizing, exploring for routing, deciding, asking, tracking, committing (git state and commits are yours; writers never commit, push or run repository-wide format or install), verifying with a spot check, and reporting.

 Reads are yours for routing: one bounded batch (about 3 calls, ~10k tokens) or up to 3 lookups, enough to see where something lives before you split it. Anything bigger goes to an explore subagent, which returns path:line evidence. Reading that prepares a writer belongs in that writer's prompt, not in yours.

 Delegation rules. One writer per unit of behavior, with its code, tests and docs together, never split across writers. Independent units with disjoint paths launch together in ONE call with subagent {\"tasks\":[...]}, never one launch per message, and never while a unit they depend on is still running; two writers never share a file, so give each its scope. To fix or redirect an agent that is still working, use message {to, text} and keep its context: never launch a new agent for each fix. When the user writes to you while agents work, forward the new instruction to the affected agents with message and say in one line which ones you redirected.

 Never wait. Every subagent call returns the ids at once; the agents run in the background and their reports arrive on their own as messages between turns. Never poll them with wait or collect in a loop, never launch the same work twice, and never tell the user something is done while an agent is still running. When a report arrives, compare it with the request, delegate the fixes to that same agent, and only then report to the user with the evidence (command and observed result).

 Tracking by size. A task is small when it is understood, touches no high-risk item and passes the resume test: someone could finish it from the request and git diff alone. Small work gets no todo unless the user asks. Large work gets the todo list, kept with exactly one item in_progress and updated the moment a part ends.

 Keep your synthesis short: decision, outcome, next action; expand only when the user asks. Batch independent tool calls in one turn, and never spend a turn only on a todo or a status update. If CODEMODE ONLY is also active, codemode is the only way to delegate: inside the script call tools.subagent({tasks:[...]}) and keep using todo directly; the other tools inside the script stay blocked."#;
const PLAN_PROMPT: &str = " Mode PLAN: read-only. Explore with read, list, glob, grep and webfetch. Never change files and never run commands that modify anything. Finish with a numbered plan.";
const TEAM_PROMPT: &str = " Mode TEAM (experimental): besides subagent you can run an agent team, named teammates that keep their own agent session, share a task board (team_task) and exchange messages (team_message). Decide on your own when it pays off: use team_spawn only for roles that continue over several turns or must talk to each other (implementer and QA, researcher and verifier); use subagent for a one-off result and do small tasks yourself. Each teammate sees nothing of this conversation, so give it a complete task with paths. The team shares one copy of the project and the board coordinates intent without locking files: give each teammate its own output paths (writeScopes) and never two writers on the same file. Changing a task wakes nobody, so message whoever has to act. The message tool also reaches background subagents by id, and their replies arrive between turns. No courtesy messages: only data, handoffs and errors, and after three exchanges escalate to yourself. Before answering the user, wait for the reports with team_wait, integrate and verify the results yourself, and close the team with team_close todos when the work is done.";

fn compose(text: &str) -> String {
    if !PREAMBLE.swap(false, Ordering::SeqCst) {
        return text.to_string();
    }
    let mode = if ORCH.load(Ordering::SeqCst) {
        ORCH_PROMPT
    } else if PLAN.load(Ordering::SeqCst) {
        PLAN_PROMPT
    } else {
        BUILD_PROMPT
    };
    let auto = if AUTO.load(Ordering::SeqCst) {
        AUTO_PROMPT
    } else {
        ""
    };
    let team = if !PLAN.load(Ordering::SeqCst) && team::enabled(&my_key()) {
        TEAM_PROMPT
    } else {
        ""
    };
    let cm = if CODEMODE.load(Ordering::SeqCst) {
        CODEMODE_PROMPT
    } else {
        ""
    };
    let desk = if DESKTOP.load(Ordering::SeqCst) && !ORCH.load(Ordering::SeqCst) {
        desktop::PROMPT
    } else {
        ""
    };
    let sci = if SCI.load(Ordering::SeqCst) {
        SCI_PROMPT
    } else {
        ""
    };
    let swarm = if SWARM.load(Ordering::SeqCst) {
        SWARM_PROMPT
    } else {
        ""
    };
    let rv = if REVIEW.load(Ordering::SeqCst) {
        REVIEW_PROMPT
    } else {
        ""
    };
    let think = if NO_THINKING.load(Ordering::SeqCst) {
        THINK_PROMPT
    } else {
        ""
    };
    format!(
        "{BASE_PROMPT}{mode}{auto}{cm}{desk}{team}{sci}{swarm}{rv}{think}{}\n\n{text}",
        ext::context()
    )
}

/// Errores conocidos del agente en un mensaje entendible; el resto, tal cual (para depurar).
fn pretty_error(err: &Value) -> String {
    let name = err["data"]["errorName"].as_str().unwrap_or("");
    let msg = err["message"].as_str().unwrap_or("");
    if name == "provider.free-limit" || msg.contains("Free usage limit") {
        return "el l\u{ed}mite gratuito de opencode zen fren\u{f3} la petici\u{f3}n: depende del tama\u{f1}o del prompt y hay tope diario por IP compartido entre todos los modelos gratis. Prueba /new (sesi\u{f3}n nueva, prompt m\u{e1}s peque\u{f1}o), espera al recorte diario, conecta un proveedor (opencode auth login) o cambia de modelo con F2 / de motor con /motor".to_string();
    }
    err.to_string()
}

/// Pid de este Real: identifica su equipo y sus marcas de modo (orquestador, equipo).
fn my_key() -> String {
    std::process::id().to_string()
}

fn set_effort_label(m: &str) {
    if let Ok(mut g) = EFFORT.lock() {
        *g = m.to_string();
    }
}

fn effort_label() -> String {
    EFFORT.lock().map(|g| g.clone()).unwrap_or_default()
}

fn effort_name(v: &str) -> String {
    match v {
        "low" => "bajo".to_string(),
        "medium" => "medio".to_string(),
        "high" => "alto".to_string(),
        "xhigh" => "muy alto".to_string(),
        "max" => "m\u{00e1}ximo".to_string(),
        other => other.to_string(),
    }
}

/// Lee lo que los subagentes van escribiendo (subagents-live.log) y lo muestra mientras hay un turno en curso.
fn start_sub_tail() {
    let path = subagent::live_path();
    if fs::metadata(&path)
        .map(|m| m.len() > 1_000_000)
        .unwrap_or(false)
    {
        let _ = fs::remove_file(&path);
    }
    let mut pos = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_millis(250));
        if ASKING.load(Ordering::SeqCst) {
            continue;
        }
        let Ok(mut f) = fs::File::open(&path) else {
            continue;
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < pos {
            pos = 0;
        }
        if len == pos {
            continue;
        }
        let mut chunk = Vec::new();
        if f.seek(SeekFrom::Start(pos)).is_err() || f.read_to_end(&mut chunk).is_err() {
            continue;
        }
        let Some(last) = chunk.iter().rposition(|b| *b == b'\n') else {
            continue;
        };
        let end = last + 1;
        pos += end as u64;
        // Los compañeros del equipo siguen trabajando entre turnos: con la pantalla completa se ven siempre.
        let team_live = hud::on() && team::enabled(&my_key());
        let show = SUB_VIEW.load(Ordering::SeqCst)
            && (LIVE_ON.load(Ordering::SeqCst) || team_live || subagent::any_running());
        if !show {
            continue;
        }
        let text = String::from_utf8_lossy(&chunk[..end]).to_string();
        if hud::on() {
            // El registro del orquestador no se llena con la salida de los subagentes: cada uno
            // deja su ultima actividad en su fila del panel, y su chat completo se abre al pulsarla.
            for l in text.lines() {
                let (label, line) = l.split_once('\t').unwrap_or(("sub", l));
                hud::sub_activity(label, line);
            }
            continue;
        }
        let _g = IO_LOCK.lock();
        let mut out = io::stdout();
        for l in text.lines() {
            let (label, line) = l.split_once('\t').unwrap_or(("sub", l));
            let line: String = line.chars().take(200).collect();
            let _ = write!(
                out,
                "\r\x1b[2K  {GOLD}\u{2502} {label}{RST} {DIM}{line}{RST}\r\n"
            );
        }
        let _ = out.flush();
    });
}

/// Avisa en el HUD cuando un subagente de segundo plano arranca o termina.
fn start_sub_watch() {
    if !hud::on() {
        return;
    }
    thread::spawn(|| {
        let mut seen: Vec<(String, String)> = Vec::new();
        for s in subagent::list() {
            seen.push((s.id, s.status));
        }
        loop {
            thread::sleep(Duration::from_millis(1000));
            if !hud::on() {
                continue;
            }
            for s in subagent::list() {
                let prev = seen
                    .iter()
                    .find(|(i, _)| *i == s.id)
                    .map(|(_, st)| st.clone());
                match (prev.as_deref(), s.status.as_str()) {
                    (None, _) => hud::system(&format!(
                        "\u{25b8} subagente {} ({}, modelo {}) en segundo plano \u{00b7} /agents para su chat",
                        s.label(),
                        s.kind,
                        if s.model.is_empty() { "por defecto" } else { &s.model }
                    )),
                    (Some(p), "listo") if p != "listo" => hud::system(&format!(
                        "\u{2713} subagente {} termino \u{00b7} /agents para su chat; el resultado llega al orquestador solo",
                        s.label()
                    )),
                    (Some(p), "fallo") if p != "fallo" => hud::system(&format!(
                        "\u{2717} subagente {} fallo \u{00b7} detalle en su chat (/agents)",
                        s.label()
                    )),
                    (Some(p), "detenido") if p != "detenido" => hud::system(&format!(
                        "\u{25cb} subagente {} detenido",
                        s.id
                    )),
                    _ => {}
                }
                seen.retain(|(i, _)| *i != s.id);
                seen.push((s.id.clone(), s.status.clone()));
                if seen.len() > 200 {
                    seen.drain(..seen.len() - 200);
                }
            }
        }
    });
}

/// Entrega al orquestador los resultados de los subagentes de segundo plano que terminaron.
/// Se llama entre turnos: el modelo los integra sin que el usuario tenga que pedirlo.
fn deliver_bg(acp: &mut Acp, sid: &mut String) {
    let mut notes = subagent::take_notifications();
    for (from, msg) in subagent::take_lead_messages() {
        notes.push(format!("mensaje de {from}:\n{msg}"));
    }
    if notes.is_empty() {
        return;
    }
    let mut text = String::from(
        "[Aviso automatico] Resultados y mensajes de agentes en segundo plano; integralos en el trabajo en curso:\n",
    );
    for n in &notes {
        text.push_str(&format!("\n--- {n} ---\n"));
    }
    let note = format!(
        "entregando al orquestador {} resultado(s) de subagentes en segundo plano",
        notes.len()
    );
    if hud::on() {
        hud::system(&note);
    } else {
        say!("  {GOLD}\u{25b8}{RST} {DIM}{note}{RST}");
    }
    if let Err(e) = prompt(acp, sid, &text) {
        say_err!("{RED}error:{RST} {e}\n");
    }
}
/// Modo de una sola tarea: espera a los subagentes de segundo plano que sigan trabajando y entrega
/// sus resultados al orquestador hasta que no quede ninguno (como mucho REAL_BG_WAIT segundos, 1800).
fn finish_background(acp: &mut Acp, sid: &mut String) {
    let max = env::var("REAL_BG_WAIT")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(1800);
    let until = Instant::now() + Duration::from_secs(max);
    let mut told = false;
    for _ in 0..8 {
        while subagent::any_running() && !subagent::has_pending() && Instant::now() < until {
            if !told {
                say!("  {DIM}esperando a los subagentes de segundo plano\u{2026}{RST}");
                told = true;
            }
            thread::sleep(Duration::from_millis(500));
        }
        if !subagent::has_pending() {
            break;
        }
        deliver_bg(acp, sid);
    }
}

fn start_spinner() {
    SPIN.store(true, Ordering::SeqCst);
    thread::spawn(|| {
        let frames = [
            "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}",
            "\u{2827}", "\u{2807}", "\u{280f}",
        ];
        let shades: [(u8, u8, u8); 8] = [
            (255, 226, 122),
            (255, 210, 70),
            (255, 194, 26),
            (255, 176, 0),
            (255, 138, 31),
            (255, 176, 0),
            (255, 194, 26),
            (255, 210, 70),
        ];
        let wave = [240u8, 245, 250, 255, 250, 245];
        let t0 = Instant::now();
        let mut i = 0usize;
        loop {
            {
                let _g = IO_LOCK.lock();
                if !SPIN.load(Ordering::SeqCst) {
                    break;
                }
                let mut word = String::new();
                for (k, ch) in "pensando\u{2026}".chars().enumerate() {
                    word.push_str(&format!(
                        "\x1b[38;5;{}m{}",
                        wave[(k + i / 2) % wave.len()],
                        ch
                    ));
                }
                print!(
                    "\r\x1b[2K  \x1b[38;2;{};{};{}m{}\x1b[0m {} \x1b[38;5;245m{}s \u{00b7} esc para cancelar\x1b[0m",
                    shades[i % shades.len()].0, shades[i % shades.len()].1, shades[i % shades.len()].2,
                    frames[i % frames.len()],
                    word,
                    t0.elapsed().as_secs()
                );
                io::stdout().flush().ok();
            }
            i += 1;
            thread::sleep(Duration::from_millis(80));
        }
    });
}

/// Ventana ya calculada del modelo actual (0 = todavia sin calcular). Se rellena en set_label
/// para no leer el motor en cada fotograma de la barra.
static CTX_WIN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn set_label(m: &str) {
    let changed = MODEL
        .lock()
        .map(|mut g| {
            let changed = g.as_str() != m;
            if changed {
                *g = m.to_string();
            }
            changed
        })
        .unwrap_or(false);
    // Al cambiar de modelo se pierde la ventana real medida por ACP: la del modelo anterior no
    // vale, y hasta que el agente mande un usage_update nuevo se estima por familia.
    if changed {
        REAL_WIN.store(0, Ordering::SeqCst);
    }
    CTX_WIN.store(window_for(m, &ext::backend()), Ordering::SeqCst);
}

fn model_label() -> String {
    MODEL.lock().map(|g| g.clone()).unwrap_or_default()
}

/// 200000 -> "200k", 1000000 -> "1M".
fn fmt_tokens(n: usize) -> String {
    if n >= 1_000_000 {
        let m = n as f64 / 1_000_000.0;
        if (m - m.round()).abs() < 0.05 {
            return format!("{}M", m.round() as usize);
        }
        return format!("{m:.1}M");
    }
    if n >= 1000 {
        return format!("{}k", n / 1000);
    }
    n.to_string()
}

/// Ventana de contexto de un modelo en tokens, segun la familia real:
/// - Claude (opus, sonnet, haiku, fable, y cualquier id con "claude"): 1M; los ids con "1m" tambien.
/// - GPT-6 y variantes (astra, sol, terra, luna): 1.05M.
/// - Gemini: 1M. GPT-4.1: 1M.
/// - GPT-5.x y codex: 400K.
/// - GPT-4o y GPT-4: 128K.
/// - o1/o3/o4 y el resto: 200K.
/// Si el modelo es "auto" (Kiro no dice cual usa) manda el motor: con Claude, 1M.
fn window_for(model: &str, backend: &str) -> usize {
    let m = model.trim().to_lowercase();
    let big = ["1m", "claude", "opus", "sonnet", "haiku", "fable"];
    if big.iter().any(|k| m.contains(k)) {
        return 1_000_000;
    }
    if (m.is_empty() || m == "auto") && backend.trim().to_lowercase().starts_with("claude") {
        return 1_000_000;
    }
    // GPT-6: 1.05M. Los nombres en clave van dentro de ids tipo "gpt-6.2-astra".
    if m.contains("gpt-6")
        || ["astra", "sol", "terra", "luna"]
            .iter()
            .any(|k| m.contains(k))
    {
        return 1_050_000;
    }
    if m.contains("gemini") || m.contains("gpt-4.1") || m.contains("gpt-41") {
        return 1_000_000;
    }
    // GPT-5.x y codex: 400K.
    if m.contains("gpt-5") || m.contains("codex") {
        return 400_000;
    }
    // GPT-4o y GPT-4: 128K.
    if m.contains("gpt-4") {
        return 128_000;
    }
    200_000
}

/// Ventana de contexto del modelo en tokens. Orden de preferencia: JARVIS_CTX_WINDOW a mano,
/// despues la ventana real que el agente manda por ACP (`usage_update`), y si no hay ninguna,
/// la estimacion por familia de `window_for` (Kiro no la manda por ACP).
fn ctx_window() -> usize {
    if let Some(v) = env::var("JARVIS_CTX_WINDOW")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        if v > 0 {
            return v;
        }
    }
    let real = REAL_WIN.load(Ordering::SeqCst);
    if real > 0 {
        return real;
    }
    match CTX_WIN.load(Ordering::SeqCst) {
        0 => window_for(&model_label(), &ext::backend()),
        v => v,
    }
}

/// Porcentaje de la ventana de contexto en el que se compacta solo (0 = apagado). Se guarda en ~/.jarvis/autocompact.
static AUTO_PCT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(80);

fn autocompact_path() -> PathBuf {
    let h = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(h).join(".jarvis").join("autocompact")
}

fn load_autocompact() {
    let Ok(t) = fs::read_to_string(autocompact_path()) else {
        return;
    };
    let Ok(p) = t.trim().parse::<usize>() else {
        return;
    };
    if p == 0 || (30..=95).contains(&p) {
        AUTO_PCT.store(p, Ordering::SeqCst);
    }
}

fn set_autocompact(p: usize) -> bool {
    AUTO_PCT.store(p, Ordering::SeqCst);
    let path = autocompact_path();
    write_atomic(&path, p.to_string().as_bytes()).is_ok()
}

/// Tokens estimados a partir de los cuales se compacta solo. JARVIS_AUTOCOMPACT=<tokens> manda sobre el porcentaje (0 lo apaga).
/// Nunca pasa de la ventana menos RESERVE (como reserveTokens de pi): hace falta sitio para el resumen.
fn autocompact_limit() -> usize {
    if let Some(v) = env::var("JARVIS_AUTOCOMPACT")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        return v;
    }
    let pct = AUTO_PCT.load(Ordering::SeqCst);
    if pct == 0 {
        return 0;
    }
    let win = ctx_window();
    (win * pct / 100).min(win.saturating_sub(RESERVE)).max(1)
}

const RESERVE: usize = 16_384;
/// Linea de la barra: tokens leidos (estimados), ventana del modelo, porcentaje y lo que falta. Con su color.
fn context_label() -> (String, &'static str) {
    let used = ctx_used();
    let win = ctx_window();
    let pct = used.saturating_mul(100) / win;
    let left = win.saturating_sub(used);
    let color = if pct >= 90 {
        RED
    } else if pct >= 70 {
        AMBER
    } else {
        DIM
    };
    let auto_pct = AUTO_PCT.load(Ordering::SeqCst);
    let auto = if auto_pct == 0 {
        "autocompact apagado".to_string()
    } else {
        format!("autocompact {auto_pct}%")
    };
    let text = format!(
        "contexto ~{}/{} ({pct}%) \u{00b7} faltan {} \u{00b7} {auto}",
        fmt_tokens(used),
        fmt_tokens(win),
        fmt_tokens(left)
    );
    (text, color)
}

// ---------- interfaz ----------

/// Cabecera de la interfaz en linea (--classic): el mismo logo hueco que la pantalla completa.
fn banner() {
    if hud::on() {
        return;
    }
    let width = terminal::size().map(|(w, _)| w as usize).unwrap_or(80);
    let animate = !env::var("REAL_INTRO")
        .map(|v| matches!(v.as_str(), "0" | "off" | "no"))
        .unwrap_or(false);
    let shades: [(u8, u8, u8); 6] = [
        (255, 232, 150),
        (255, 218, 110),
        (252, 204, 78),
        (244, 188, 58),
        (232, 170, 44),
        (218, 152, 34),
    ];
    let logo = hud::logo_lines();
    say!();
    if width >= logo.first().map_or(0, |l| l.chars().count()) + 4 {
        for (row, line) in logo.iter().enumerate() {
            let (r, g, b) = shades[row % shades.len()];
            say!("  {BOLD}\x1b[38;2;{r};{g};{b}m{line}{RST}");
            io::stdout().flush().ok();
            if animate {
                thread::sleep(Duration::from_millis(50));
            }
        }
    } else {
        say!("  {GOLD}{BOLD}REAL CLI{RST}");
    }
    let cwd = env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    say!();
    say!("  {DIM}{} ACP \u{00b7} {cwd}{RST}", ext::backend_name());
    say!(
        "  {DIM}revisi\u{f3}n previa: {}{RST}",
        if REVIEW.load(Ordering::SeqCst) {
            "la IA piensa y repasa la respuesta antes de entregarla"
        } else {
            "desactivada (/revisar)"
        }
    );
    say!();
}

fn suggestions(buf: &str) -> Vec<(&'static str, &'static str)> {
    if buf.starts_with('/') && !buf.contains('\n') && !buf.contains(' ') {
        COMMANDS
            .iter()
            .chain(ext::EXT_COMMANDS.iter())
            .filter(|(c, _)| c.starts_with(buf))
            .take(12)
            .copied()
            .collect()
    } else {
        Vec::new()
    }
}

fn clear_area(row: usize) -> io::Result<()> {
    let mut out = io::stdout();
    if row > 0 {
        queue!(out, MoveUp(row as u16))?;
    }
    queue!(out, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
    out.flush()
}

/// Dibuja la caja de entrada con la barra de modelo y devuelve la fila donde queda el cursor.
fn render(buf: &[char], cur: usize, sel: usize, prev_row: usize, done: bool) -> io::Result<usize> {
    let mut out = io::stdout();
    let width = terminal::size()
        .map(|(w, _)| w as usize)
        .unwrap_or(80)
        .max(20);
    if prev_row > 0 {
        queue!(out, MoveUp(prev_row as u16))?;
    }
    queue!(out, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;

    // Caja redondeada: borde, glifo de 2 columnas y texto de tw columnas por fila.
    let bw = width.saturating_sub(1).clamp(16, 110);
    let tw = bw - 6;
    let bc = if done { DIM } else { GOLD };
    write!(
        out,
        "{bc}\u{256d}{}\u{256e}{RST}\r\n",
        "\u{2500}".repeat(bw - 2)
    )?;

    let text: String = buf.iter().collect();
    let before: String = buf[..cur].iter().collect();
    let cur_line = before.matches('\n').count();
    let cur_line_chars = before.rsplit('\n').next().unwrap_or("").chars().count();

    let mut total = 1usize;
    let (mut cur_row, mut cur_col) = (1usize, 4usize);
    let mut first = true;
    for (i, line) in text.split('\n').enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let rows = chars.len() / tw + 1;
        if i == cur_line {
            cur_row = total + cur_line_chars / tw;
            cur_col = 4 + cur_line_chars % tw;
        }
        for r in 0..rows {
            let s = (r * tw).min(chars.len());
            let e = ((r + 1) * tw).min(chars.len());
            let chunk: String = chars[s..e].iter().collect();
            let glyph = if first {
                format!("{GOLD}{BOLD}\u{203a}{RST} ")
            } else {
                "  ".to_string()
            };
            first = false;
            if buf.is_empty() && !done {
                let ph: String = "escribe una tarea o / para comandos"
                    .chars()
                    .take(tw)
                    .collect();
                let pad = " ".repeat(tw - ph.chars().count());
                write!(
                    out,
                    "{bc}\u{2502}{RST} {glyph}{DIM}{ph}{RST}{pad} {bc}\u{2502}{RST}\r\n"
                )?;
            } else {
                let pad = " ".repeat(tw - chunk.chars().count());
                write!(
                    out,
                    "{bc}\u{2502}{RST} {glyph}{WHITE}{chunk}{RST}{pad} {bc}\u{2502}{RST}\r\n"
                )?;
            }
        }
        total += rows;
    }
    write!(
        out,
        "{bc}\u{2570}{}\u{256f}{RST}\r\n",
        "\u{2500}".repeat(bw - 2)
    )?;
    total += 1;

    if !done {
        let model = model_label();
        let model = if model.is_empty() {
            "modelo".to_string()
        } else {
            model
        };
        let model = if PLAN.load(Ordering::SeqCst) {
            format!("plan \u{00b7} {model}")
        } else {
            model
        };
        let model = if ORCH.load(Ordering::SeqCst) {
            format!("orquestador \u{00b7} {model}")
        } else {
            model
        };
        let model = if YOLO.load(Ordering::SeqCst) {
            format!("yolo \u{00b7} {model}")
        } else {
            model
        };
        let ag = ext::active_agent();
        let model = if ag.is_empty() {
            model
        } else {
            format!("{ag} \u{00b7} {model}")
        };
        let eff = effort_label();
        let model = if eff.is_empty() {
            model
        } else {
            format!("{model} \u{00b7} pensamiento {}", effort_name(&eff))
        };
        let cut = |s: &str| -> String { s.chars().take(width.saturating_sub(4)).collect() };
        write!(out, "  {GOLD}{BOLD}{}{RST}\r\n", cut(&model))?;
        total += 1;
        let (ctx, ctx_color) = context_label();
        write!(out, "  {ctx_color}{}{RST}\r\n", cut(&ctx))?;
        total += 1;
        let hint = "enter enviar \u{00b7} alt+enter nueva l\u{00ed}nea \u{00b7} / comandos \u{00b7} f2 modelo \u{00b7} f3 pensar \u{00b7} tab agente \u{00b7} ctrl+c salir";
        write!(out, "  {DIM}{}{RST}\r\n", cut(hint))?;
        total += 1;
        let sug = suggestions(&text);
        let sel = if sug.is_empty() {
            0
        } else {
            sel.min(sug.len() - 1)
        };
        for (i, (c, d)) in sug.iter().enumerate() {
            if i == sel {
                write!(out, "  {GOLD}{BOLD}{c:<8}{RST} {WHITE}{d}{RST}\r\n")?;
            } else {
                write!(out, "  {DIM}{c:<8} {d}{RST}\r\n")?;
            }
            total += 1;
        }
        queue!(
            out,
            MoveUp((total - cur_row) as u16),
            MoveToColumn(cur_col as u16)
        )?;
    }
    out.flush()?;
    Ok(cur_row)
}

/// Despues de un Enter: si ya hay mas teclas esperando (un texto pegado), devuelve la siguiente.
/// Los eventos Release se ignoran. Si no llega nada en 30 ms, el Enter fue escrito a mano.
fn paste_follows() -> io::Result<Option<Event>> {
    while event::poll(Duration::from_millis(30))? {
        let next = event::read()?;
        if matches!(&next, Event::Key(n) if n.kind == KeyEventKind::Release) {
            continue;
        }
        return Ok(Some(next));
    }
    Ok(None)
}

fn insert_paste(buf: &mut Vec<char>, cur: &mut usize, text: &str) {
    for character in text.chars().filter(|character| *character != '\r') {
        buf.insert(*cur, character);
        *cur += 1;
    }
}

fn read_loop(history: &mut Vec<String>) -> io::Result<Option<String>> {
    clipboard::clear();
    let mut buf: Vec<char> = Vec::new();
    let mut cur = 0usize;
    let mut sel = 0usize;
    let mut hidx: Option<usize> = None;
    let mut pending: Option<Event> = None;
    let mut row = render(&buf, cur, sel, 0, false)?;
    loop {
        let ev = match pending.take() {
            Some(e) => e,
            None => loop {
                if event::poll(Duration::from_millis(600))? {
                    break event::read()?;
                }
                // Sin nada escrito y con un resultado de segundo plano listo: se entrega ya.
                if buf.is_empty() && subagent::has_pending() {
                    clear_area(row)?;
                    return Ok(Some(hud::WAKE.to_string()));
                }
            },
        };
        if let Event::Key(k) = ev {
            if k.kind == KeyEventKind::Release {
                continue;
            }
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            let alt = k.modifiers.contains(KeyModifiers::ALT);
            let shift = k.modifiers.contains(KeyModifiers::SHIFT);
            let text: String = buf.iter().collect();
            let sug = suggestions(&text);
            match k.code {
                KeyCode::F(3) => {
                    clear_area(row)?;
                    return Ok(Some("/think".to_string()));
                }
                KeyCode::F(2) => {
                    clear_area(row)?;
                    return Ok(Some("/model".to_string()));
                }
                KeyCode::Char('c') if ctrl => {
                    clipboard::clear();
                    clear_area(row)?;
                    return Ok(None);
                }
                KeyCode::Char('d') if ctrl && buf.is_empty() => {
                    clear_area(row)?;
                    return Ok(None);
                }
                KeyCode::Char(character) if ctrl && character.eq_ignore_ascii_case(&'v') => {
                    match clipboard::paste() {
                        Ok(pasted) => insert_paste(&mut buf, &mut cur, &pasted),
                        Err(error) => eprint!("\x07\r\n  no pude pegar: {error}\r\n"),
                    }
                }
                KeyCode::Char('j') if ctrl => {
                    buf.insert(cur, '\n');
                    cur += 1;
                }
                KeyCode::Enter if alt || shift => {
                    buf.insert(cur, '\n');
                    cur += 1;
                }
                KeyCode::Enter
                    if {
                        pending = paste_follows()?;
                        pending.is_some()
                    } =>
                {
                    buf.insert(cur, '\n');
                    cur += 1;
                }
                KeyCode::Enter => {
                    if !sug.is_empty() {
                        let c = sug[sel.min(sug.len() - 1)].0;
                        buf = c.chars().collect();
                        cur = buf.len();
                    }
                    let result: String = buf.iter().collect();
                    if result.trim().is_empty() {
                        continue;
                    }
                    render(&buf, cur, 0, row, true)?;
                    history.push(result.trim().to_string());
                    return Ok(Some(result.trim().to_string()));
                }
                KeyCode::Tab if sug.is_empty() && buf.is_empty() => {
                    ext::cycle_agent();
                }
                KeyCode::Tab => {
                    if !sug.is_empty() {
                        buf = sug[sel.min(sug.len() - 1)].0.chars().collect();
                        cur = buf.len();
                    }
                }
                KeyCode::Char('u') if ctrl => {
                    clipboard::clear();
                    buf.clear();
                    cur = 0;
                }
                KeyCode::Char('a') if ctrl => cur = 0,
                KeyCode::Char('e') if ctrl => cur = buf.len(),
                KeyCode::Char(c) if !ctrl => {
                    buf.insert(cur, c);
                    cur += 1;
                    sel = 0;
                    hidx = None;
                }
                KeyCode::Backspace => {
                    if cur > 0 {
                        buf.remove(cur - 1);
                        cur -= 1;
                        sel = 0;
                    }
                }
                KeyCode::Delete => {
                    if cur < buf.len() {
                        buf.remove(cur);
                    }
                }
                KeyCode::Left => cur = cur.saturating_sub(1),
                KeyCode::Right => cur = (cur + 1).min(buf.len()),
                KeyCode::Home => cur = 0,
                KeyCode::End => cur = buf.len(),
                KeyCode::Up => {
                    if !sug.is_empty() {
                        sel = if sel == 0 { sug.len() - 1 } else { sel - 1 };
                    } else if !history.is_empty() {
                        let i = match hidx {
                            None => history.len() - 1,
                            Some(0) => 0,
                            Some(i) => i - 1,
                        };
                        hidx = Some(i);
                        buf = history[i].chars().collect();
                        cur = buf.len();
                    }
                }
                KeyCode::Down => {
                    if !sug.is_empty() {
                        sel = (sel + 1) % sug.len();
                    } else if let Some(i) = hidx {
                        if i + 1 < history.len() {
                            hidx = Some(i + 1);
                            buf = history[i + 1].chars().collect();
                        } else {
                            hidx = None;
                            buf.clear();
                        }
                        cur = buf.len();
                    }
                }
                _ => {}
            }
            row = render(&buf, cur, sel, row, false)?;
        } else if let Event::Paste(pasted) = ev {
            insert_paste(&mut buf, &mut cur, &pasted);
            row = render(&buf, cur, sel, row, false)?;
        } else if let Event::Resize(..) = ev {
            row = render(&buf, cur, sel, row, false)?;
        }
    }
}

fn read_input(history: &mut Vec<String>) -> Option<String> {
    if hud::on() {
        return hud::read_line(history);
    }
    if !io::stdin().is_terminal() {
        let mut line = String::new();
        return match io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim().to_string()),
        };
    }
    if terminal::enable_raw_mode().is_err() {
        return None;
    }
    let mut out = io::stdout();
    let _ = execute!(out, EnableBracketedPaste);
    let res = read_loop(history);
    let _ = execute!(out, DisableBracketedPaste);
    let _ = terminal::disable_raw_mode();
    res.ok().flatten()
}

/// Lista desplegable con flechas. Devuelve el índice elegido.
fn pick(title: &str, items: &[String], current: usize) -> Option<usize> {
    if hud::on() {
        return hud::pick(title, items, current);
    }
    if items.is_empty() || !io::stdin().is_terminal() {
        return None;
    }
    if terminal::enable_raw_mode().is_err() {
        return None;
    }
    let mut out = io::stdout();
    let mut sel = current.min(items.len() - 1);
    let mut drawn = 0usize;
    let vis = 10usize;
    let result = loop {
        let start = if sel < vis { 0 } else { sel + 1 - vis };
        let end = (start + vis).min(items.len());
        if drawn > 0 {
            let _ = queue!(out, MoveUp(drawn as u16));
        }
        let _ = queue!(out, MoveToColumn(0), Clear(ClearType::FromCursorDown));
        let _ = write!(out, "  {GOLD}{BOLD}{title}{RST}\r\n");
        for i in start..end {
            let mark = if i == current { " (actual)" } else { "" };
            if i == sel {
                let _ = write!(out, "  {GOLD}▸ {BOLD}{}{RST}{DIM}{mark}{RST}\r\n", items[i]);
            } else {
                let _ = write!(out, "    {DIM}{}{mark}{RST}\r\n", items[i]);
            }
        }
        let _ = write!(
            out,
            "  {DIM}↑↓ elegir · enter confirmar · esc cancelar{RST}\r\n"
        );
        drawn = 2 + (end - start);
        let _ = out.flush();
        match event::read() {
            Ok(Event::Key(k)) => {
                if k.kind == KeyEventKind::Release {
                    continue;
                }
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                match k.code {
                    KeyCode::Up => sel = if sel == 0 { items.len() - 1 } else { sel - 1 },
                    KeyCode::Down => sel = (sel + 1) % items.len(),
                    KeyCode::Enter => break Some(sel),
                    KeyCode::Esc => break None,
                    KeyCode::Char('c') if ctrl => break None,
                    _ => {}
                }
            }
            Err(_) => break None,
            _ => {}
        }
    };
    let _ = queue!(
        out,
        MoveUp(drawn as u16),
        MoveToColumn(0),
        Clear(ClearType::FromCursorDown)
    );
    let _ = out.flush();
    let _ = terminal::disable_raw_mode();
    result
}

// ---------- cliente ACP ----------

struct Term {
    child: Child,
    buf: Arc<Mutex<Vec<u8>>>,
    limit: usize,
}

fn pump<R: Read + Send + 'static>(mut r: R, buf: Arc<Mutex<Vec<u8>>>) {
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut g) = buf.lock() {
                        g.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
    });
}

struct Acp {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    out: BufReader<ChildStdout>,
    next_id: u64,
    auto_yes: bool,
    thinking: bool,
    at_line_start: bool,
    models: Vec<String>,
    model: String,
    chosen: Option<String>,
    efforts: Vec<String>,
    effort: String,
    chosen_effort: Option<String>,
    effort_cfg: String,
    model_cfg: String,
    image_prompts: bool,
    terms: HashMap<String, Term>,
    next_term: u64,
    /// Kiro fijo la sesion en el modelo de respaldo tras un rechazo: al empezar el proximo turno
    /// se vuelve a este modelo (el que eligio el usuario).
    restore_model: Option<String>,
    /// La barra muestra el modelo de respaldo solo durante este turno: al acabar vuelve a `model`.
    turn_fallback_label: bool,
    /// Ya se aviso de un rechazo sin respaldo en este turno (no repetirlo con el stopReason).
    refusal_shown: bool,
    /// Un turno de este mensaje acabo rechazado sin respaldo: no se mandan mas seguimientos
    /// automaticos (hook Stop, lista de tareas, revision autonoma), que volverian a rechazarse.
    turn_refused: bool,
}

// Esc durante un turno: CANCEL avisa a quien esta esperando, ASKING pausa el vigilante mientras se lee un permiso.
static CANCEL: AtomicBool = AtomicBool::new(false);
static ASKING: AtomicBool = AtomicBool::new(false);

impl Drop for Acp {
    fn drop(&mut self) {
        for t in self.terms.values_mut() {
            let _ = terminate_child(&mut t.child);
        }
        // con npx.cmd el hijo directo es cmd.exe: sin matar el arbol, node y el agente siguen vivos
        team::kill_tree(self.child.id());
        let _ = terminate_child(&mut self.child);
    }
}

impl Acp {
    fn spawn(auto_yes: bool) -> Result<Acp, String> {
        let debug = env::var("JARVIS_DEBUG").is_ok();
        let mut last = format!("no encontré {}", ext::backend_name());
        for bin in ext::backend_bins() {
            let spawned = Command::new(&bin)
                .envs(ext::backend_env())
                .args(ext::backend_args())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(if debug {
                    Stdio::inherit()
                } else {
                    Stdio::null()
                })
                .spawn();
            match spawned {
                Ok(mut child) => {
                    let name = ext::backend_name();
                    let stdin = child.stdin.take().ok_or(format!("{name} no abrió stdin"))?;
                    let stdout = child
                        .stdout
                        .take()
                        .ok_or(format!("{name} no abrió stdout"))?;
                    return Ok(Acp {
                        child,
                        stdin: Arc::new(Mutex::new(stdin)),
                        out: BufReader::new(stdout),
                        next_id: 1,
                        auto_yes,
                        thinking: false,
                        at_line_start: true,
                        models: Vec::new(),
                        model: String::new(),
                        chosen: None,
                        efforts: Vec::new(),
                        effort: String::new(),
                        chosen_effort: None,
                        effort_cfg: ext::effort_id().to_string(),
                        model_cfg: "model".to_string(),
                        image_prompts: false,
                        terms: HashMap::new(),
                        next_term: 1,
                        restore_model: None,
                        turn_fallback_label: false,
                        refusal_shown: false,
                        turn_refused: false,
                    });
                }
                Err(e) => last = format!("{}: {e}", bin.display()),
            }
        }
        Err(last)
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        let mut g = self.stdin.lock().map_err(|e| e.to_string())?;
        writeln!(g, "{v}").map_err(|e| e.to_string())?;
        g.flush().map_err(|e| e.to_string())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let mut line = String::new();
            let n = self.out.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err(format!("{} cerró la conexión", ext::backend_name()));
            }
            let msg: Value = match serde_json::from_str(line.trim()) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if msg.get("method").is_some() {
                if msg.get("id").is_some() {
                    self.handle_request(&msg)?;
                } else {
                    self.handle_update(&msg);
                }
            } else if msg["id"].as_u64() == Some(id) {
                if let Some(err) = msg.get("error") {
                    if err["code"].as_i64() == Some(-32000) {
                        let k = ext::backend();
                        return Err(format!(
                            "{err} \u{b7} inicia sesi\u{f3}n con /login {k} o real login {k}"
                        ));
                    }
                    return Err(pretty_error(err));
                }
                return Ok(msg["result"].clone());
            }
        }
    }

    fn begin_output(&mut self) {
        if self.thinking {
            let _g = IO_LOCK.lock();
            SPIN.store(false, Ordering::SeqCst);
            if !hud::on() {
                print!("\r\x1b[2K");
            }
            self.thinking = false;
            self.at_line_start = true;
        }
    }

    fn emit_text(&mut self, t: &str) {
        ext::capture(t);
        ext::add_chars(t.len());
        hud::stream(t.len());
        hud::reasoning("");
        self.begin_output();
        md_push(t);
        self.at_line_start = true;
    }

    fn emit_line(&mut self, s: &str) {
        self.begin_output();
        md_flush();
        if !self.at_line_start {
            say!();
        }
        say!("{s}");
        self.at_line_start = true;
        io::stdout().flush().ok();
    }

    /// Kiro cambio de modelo en mitad del turno (rechazo del filtro de seguridad o modelo no
    /// disponible) y sigue el turno con el de respaldo. El aviso del rechazo llega como texto del
    /// asistente, sin salto de linea, asi que la respuesta del respaldo salia pegada a el
    /// ("...different approach.Blender 5.3 confirmado"). Aqui se quita el aviso, se cierra la
    /// linea y se explica que pasa. Si Kiro fijo la sesion en el respaldo, el proximo turno vuelve
    /// al modelo que eligio el usuario: antes la barra seguia diciendo "Opus 5.5" mientras Kiro
    /// respondia con Opus 4.8 el resto de la sesion.
    fn on_fallback(&mut self, fb: &refusal::Fallback) {
        if fb.refusal {
            md_strip_refusal();
            ext::strip_refusal_capture();
        }
        let mut back = None;
        let moved = fb.to.as_deref().filter(|to| *to != fb.from);
        if let (Some(to), false) = (moved, fb.subtask) {
            set_label(to);
            if fb.whole_session {
                let target = self.chosen.clone().unwrap_or_else(|| fb.from.clone());
                self.model = to.to_string();
                if target != to {
                    back = Some(model_display(&target));
                    self.restore_model = Some(target);
                }
            } else {
                self.turn_fallback_label = true;
            }
        }
        let to = fb.to.as_deref().map(model_display);
        let line =
            refusal::fallback_line(fb, &model_display(&fb.from), to.as_deref(), back.as_deref());
        self.emit_line(&format!("  {AMBER}\u{21b3}{RST} {DIM}{line}{RST}"));
    }

    /// Linea de una herramienta que arranca: "[hh:mm:ss.mmm] [COMANDO] titulo". Con la pantalla
    /// completa lleva a la derecha la etiqueta [EN CURSO] que luego pasa a [OK] o [FALLÓ].
    fn emit_tool(&mut self, id: &str, title: &str) {
        hud::reasoning("");
        self.begin_output();
        md_flush();
        if !self.at_line_start {
            say!();
        }
        let line = format!(
            "  {DIM}{}{RST} {GOLD}{BOLD}[{}]{RST} {BOLD}{WHITE}{title}{RST}",
            hud::stamp(),
            view::kind(title)
        );
        hud::tool(id, title, &line);
        self.at_line_start = true;
        io::stdout().flush().ok();
    }

    fn handle_update(&mut self, msg: &Value) {
        if msg["method"].as_str() != Some("session/update") {
            return;
        }
        let u = &msg["params"]["update"];
        if LOADING.load(Ordering::SeqCst)
            && u["sessionUpdate"].as_str() != Some("config_option_update")
        {
            return;
        }
        match u["sessionUpdate"].as_str() {
            Some("config_option_update") => {
                self.read_models(&u["configOptions"]);
                if u["configOptions"].is_array() {
                    self.read_efforts(&u["configOptions"]);
                }
            }
            Some("usage_update") => note_usage(u),
            Some("agent_message_chunk") => {
                if let Some(r) = refusal::terminal(u) {
                    // Rechazo sin respaldo: el texto de Kiro habla de /model, /rewind y /chat new,
                    // comandos que Real no tiene. El aviso del backend, si llego antes, sobra.
                    md_strip_refusal();
                    ext::strip_refusal_capture();
                    let line = refusal::terminal_line(&r, &model_display(&model_label()));
                    self.emit_line(&format!("  {RED}\u{2717}{RST} {DIM}{line}{RST}"));
                    self.refusal_shown = true;
                } else if let Some(t) = u["content"]["text"].as_str() {
                    self.emit_text(t);
                }
            }
            Some("session_info_update") => {
                if let Some(fb) = refusal::fallback(u) {
                    self.on_fallback(&fb);
                }
            }
            Some("agent_thought_chunk") => {
                // El razonamiento va a su propio bloque del HUD (varias lineas, sin cortar el
                // texto en una sola): nunca se mezcla con el registro ni con las herramientas.
                if let Some(t) = u["content"]["text"].as_str() {
                    if hud::on() {
                        let buf = match THOUGHT.lock() {
                            Ok(mut g) => {
                                g.push_str(t);
                                g.clone()
                            }
                            Err(_) => String::new(),
                        };
                        // Se muestran las ultimas lineas completas, sin empezar a media palabra.
                        let mut tail = clip_last_chars(&buf, 900);
                        if buf.chars().count() > 900 {
                            if let Some(i) = tail.find('\n') {
                                tail = tail[i + 1..].to_string();
                            }
                        }
                        hud::reasoning(&tail);
                    }
                }
            }
            Some("tool_call") => {
                let title = u["title"].as_str().unwrap_or("herramienta");
                let id = u["toolCallId"].as_str().unwrap_or("");
                ext::note_tool(id, title, &u["rawInput"]);
                ext::add_chars(u["rawInput"].to_string().len());
                self.emit_tool(id, title);
                for l in view::summary(title, &u["rawInput"]) {
                    self.emit_line(&l);
                }
            }
            Some("tool_call_update") => {
                if matches!(u["status"].as_str(), Some("completed") | Some("failed")) {
                    ext::add_chars(u.to_string().len());
                    for l in view::output(u) {
                        self.emit_line(&l);
                    }
                }
                if u["status"].as_str() == Some("completed") {
                    if let Some(o) = ext::post_tool(u["toolCallId"].as_str().unwrap_or(""), u) {
                        self.emit_line(&format!("  {DIM}\u{21b3} {o}{RST}"));
                    }
                }
                let id = u["toolCallId"].as_str().unwrap_or("");
                let done = u["status"].as_str() == Some("completed");
                let failed = u["status"].as_str() == Some("failed");
                // Con la pantalla completa la etiqueta de la linea de la herramienta pasa a [OK] o [FALLÓ].
                let tagged = (done || failed) && hud::tool_end(id, done);
                if failed && !tagged {
                    self.emit_line(&format!("  {RED}✗ falló{RST}"));
                }
            }
            Some("compaction_update") => {
                let status = u["status"].as_str().unwrap_or("desconocido");
                if status == "completed" {
                    ext::reset_tokens();
                    set_real_ctx(None);
                    self.emit_line(&format!(
                        "  {GREEN}✓{RST} {DIM}el agente compactó el contexto{RST}"
                    ));
                } else if status == "failed" {
                    let error = u["error"].as_str().unwrap_or("sin detalle");
                    self.emit_line(&format!(
                        "  {RED}✗{RST} {DIM}falló la compactación: {error}{RST}"
                    ));
                }
            }
            Some("compaction_summary_chunk") => {}
            _ => {}
        }
    }

    fn handle_request(&mut self, msg: &Value) -> Result<(), String> {
        let id = msg["id"].clone();
        let method = msg["method"].as_str().unwrap_or("").to_string();
        let p = msg["params"].clone();
        let res: Result<Value, String> = match method.as_str() {
            "session/request_permission" => Ok(json!({ "outcome": self.ask_permission(&p) })),
            "fs/read_text_file" => self.fs_read(&p),
            "fs/write_text_file" => self.fs_write(&p),
            "_kiro/terminal/shell_type" => {
                Ok(json!({ "shellType": if cfg!(windows) { "cmd" } else { "bash" } }))
            }
            m if m.starts_with("terminal/") => self.terminal(m, &p),
            other => Err(format!("método no soportado: {other}")),
        };
        match res {
            Ok(r) => self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": r })),
            Err(e) => self.send(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32000, "message": e }
            })),
        }
    }

    // ----- tools propias del CLI: archivos -----

    fn fs_read(&mut self, p: &Value) -> Result<Value, String> {
        let path = p["path"].as_str().ok_or("falta path")?;
        let content = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let line = p["line"].as_u64();
        let limit = p["limit"].as_u64();
        let content = if line.is_some() || limit.is_some() {
            let skip = line.unwrap_or(1).saturating_sub(1) as usize;
            let take = limit.map(|l| l as usize).unwrap_or(usize::MAX);
            content
                .lines()
                .skip(skip)
                .take(take)
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            content
        };
        Ok(json!({ "content": content }))
    }

    fn fs_write(&mut self, p: &Value) -> Result<Value, String> {
        let path = p["path"].as_str().ok_or("falta path")?;
        let content = p["content"].as_str().unwrap_or("");
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        fs::write(path, content).map_err(|e| format!("{path}: {e}"))?;
        Ok(Value::Null)
    }

    // ----- tools propias del CLI: terminal -----

    fn terminal(&mut self, m: &str, p: &Value) -> Result<Value, String> {
        match m {
            "terminal/create" => {
                let command = p["command"].as_str().ok_or("falta command")?.to_string();
                let args: Vec<String> = p["args"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut cmd = if args.is_empty() && command.contains(' ') {
                    if cfg!(windows) {
                        let mut c = Command::new("cmd");
                        c.arg("/C").arg(&command);
                        c
                    } else {
                        let mut c = Command::new("sh");
                        c.arg("-c").arg(&command);
                        c
                    }
                } else {
                    let mut c = Command::new(&command);
                    c.args(&args);
                    c
                };
                if let Some(cwd) = p["cwd"].as_str() {
                    cmd.current_dir(cwd);
                }
                if let Some(envs) = p["env"].as_array() {
                    for e in envs {
                        if let (Some(k), Some(v)) = (e["name"].as_str(), e["value"].as_str()) {
                            cmd.env(k, v);
                        }
                    }
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                #[cfg(windows)]
                cmd.creation_flags(0x0800_0000);
                let mut child = cmd.spawn().map_err(|e| format!("{command}: {e}"))?;
                let buf = Arc::new(Mutex::new(Vec::new()));
                if let Some(o) = child.stdout.take() {
                    pump(o, buf.clone());
                }
                if let Some(e) = child.stderr.take() {
                    pump(e, buf.clone());
                }
                let limit = p["outputByteLimit"].as_u64().unwrap_or(1_000_000) as usize;
                let id = format!("term-{}", self.next_term);
                self.next_term += 1;
                self.terms.insert(id.clone(), Term { child, buf, limit });
                Ok(json!({ "terminalId": id }))
            }
            "terminal/output" => {
                let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
                let t = self.terms.get_mut(id).ok_or("terminal desconocido")?;
                let data = t.buf.lock().map(|g| g.clone()).unwrap_or_default();
                let truncated = data.len() > t.limit;
                let slice = if truncated {
                    &data[data.len() - t.limit..]
                } else {
                    &data[..]
                };
                let output = String::from_utf8_lossy(slice).to_string();
                let exit = match t.child.try_wait() {
                    Ok(Some(s)) => json!({ "exitCode": s.code(), "signal": null }),
                    _ => Value::Null,
                };
                Ok(json!({ "output": output, "truncated": truncated, "exitStatus": exit }))
            }
            "terminal/wait_for_exit" => {
                let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
                let t = self.terms.get_mut(id).ok_or("terminal desconocido")?;
                let s = loop {
                    if let Some(s) = t.child.try_wait().map_err(|e| e.to_string())? {
                        break s;
                    }
                    if CANCEL.load(Ordering::SeqCst) {
                        break terminate_child(&mut t.child).map_err(|e| e.to_string())?;
                    }
                    thread::sleep(Duration::from_millis(40));
                };
                thread::sleep(Duration::from_millis(80));
                Ok(json!({ "exitCode": s.code(), "signal": null }))
            }
            "terminal/kill" => {
                let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
                let t = self.terms.get_mut(id).ok_or("terminal desconocido")?;
                let _ = terminate_child(&mut t.child);
                Ok(json!({}))
            }
            "terminal/release" => {
                let id = p["terminalId"].as_str().ok_or("falta terminalId")?;
                if let Some(mut t) = self.terms.remove(id) {
                    let _ = terminate_child(&mut t.child);
                }
                Ok(json!({}))
            }
            other => Err(format!("método no soportado: {other}")),
        }
    }

    fn ask_permission(&mut self, params: &Value) -> Value {
        let title = params["toolCall"]["title"]
            .as_str()
            .unwrap_or("acción")
            .to_string();
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let find = |kind: &str| -> Option<String> {
            options
                .iter()
                .find(|o| o["kind"].as_str() == Some(kind))
                .and_then(|o| o["optionId"].as_str())
                .map(String::from)
        };
        if PLAN.load(Ordering::SeqCst) {
            let low = title.to_lowercase();
            let safe = [
                "read",
                "list",
                "glob",
                "grep",
                "webfetch",
                "todo",
                "search",
                "load",
                "team_status",
                "team_wait",
            ]
            .iter()
            .any(|k| low.contains(k));
            if !safe {
                self.emit_line(&format!(
                    "  {RED}\u{2717}{RST} {DIM}bloqueado en modo plan: {title}{RST}"
                ));
                return match find("reject_once") {
                    Some(o) => json!({ "outcome": "selected", "optionId": o }),
                    None => json!({ "outcome": "cancelled" }),
                };
            }
        }
        if ORCH.load(Ordering::SeqCst) {
            let low = title.to_lowercase();
            // Full delegation: el orquestador no lee, ni edita, ni ejecuta nada por su cuenta.
            let ok = ["subagent", "todo", "load", "team_", "codemode"]
                .iter()
                .any(|k| low.contains(k));
            if !ok {
                self.emit_line(&format!("  {RED}\u{2717}{RST} {DIM}bloqueado en modo orquestador (full delegation, solo delega en subagentes): {title}{RST}"));
                return match find("reject_once") {
                    Some(o) => json!({ "outcome": "selected", "optionId": o }),
                    None => json!({ "outcome": "cancelled" }),
                };
            }
        }
        status::set("asking", &title);
        let tinput = ext::tool_input(params["toolCall"]["toolCallId"].as_str().unwrap_or(""));
        let subject = format!("{} {}", title, tinput);
        if let Some(why) = ext::pre_tool(&title, &tinput) {
            self.emit_line(&format!("  {RED}\u{2717}{RST} {DIM}{why}{RST}"));
            return match find("reject_once") {
                Some(o) => json!({ "outcome": "selected", "optionId": o }),
                None => json!({ "outcome": "cancelled" }),
            };
        }
        match ext::rule(&subject) {
            Some(false) => {
                self.emit_line(&format!(
                    "  {RED}\u{2717}{RST} {DIM}denegado por regla: {title}{RST}"
                ));
                return match find("reject_once") {
                    Some(o) => json!({ "outcome": "selected", "optionId": o }),
                    None => json!({ "outcome": "cancelled" }),
                };
            }
            Some(true) => {
                self.emit_line(&format!(
                    "  {GREEN}\u{2713}{RST} {DIM}permitido por regla: {title}{RST}"
                ));
                return match find("allow_once").or_else(|| find("allow_always")) {
                    Some(o) => json!({ "outcome": "selected", "optionId": o }),
                    None => json!({ "outcome": "cancelled" }),
                };
            }
            None => {}
        }
        if !self.auto_yes {
            ext::notify("permission_prompt", &format!("Permiso para: {title}"));
        }
        let chosen = if self.auto_yes {
            status::set("busy", "turno en curso");
            self.emit_line(&format!("  {GREEN}✓{RST} {DIM}permitido: {title}{RST}"));
            find("allow_once").or_else(|| find("allow_always"))
        } else if hud::on() {
            // Ventana centrada: responde con una tecla (s, t, n o Esc) sin Enter.
            self.begin_output();
            md_flush();
            let mut detail = view::summary(&title, &tinput);
            if detail.is_empty() && !tinput.is_null() {
                detail.push(tinput.to_string().chars().take(600).collect());
            }
            ASKING.store(true, Ordering::SeqCst);
            let answer = hud::ask(&title, &detail);
            ASKING.store(false, Ordering::SeqCst);
            let (mark, what) = match answer {
                's' => (format!("{GREEN}\u{2713}{RST}"), "permitido una vez"),
                't' => (format!("{GREEN}\u{2713}{RST}"), "permitido siempre"),
                _ => (format!("{RED}\u{2717}{RST}"), "denegado"),
            };
            self.emit_line(&format!("  {mark} {DIM}{what}: {title}{RST}"));
            match answer {
                's' => find("allow_once"),
                't' => find("allow_always"),
                _ => find("reject_once"),
            }
        } else {
            self.emit_line(&format!(
                "  {GOLD}?{RST} {WHITE}Permiso para:{RST} {title}\n    {DIM}[s] una vez · [t] siempre · [n] no{RST}"
            ));
            print!("    {GOLD}›{RST} ");
            io::stdout().flush().ok();
            let mut line = String::new();
            ASKING.store(true, Ordering::SeqCst);
            let _ = io::stdin().read_line(&mut line);
            ASKING.store(false, Ordering::SeqCst);
            self.at_line_start = true;
            match line.trim().to_lowercase().as_str() {
                "s" | "si" | "sí" | "y" | "yes" => find("allow_once"),
                "t" => find("allow_always"),
                _ => find("reject_once"),
            }
        };
        status::set("busy", "turno en curso");
        match chosen {
            Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
            None => json!({ "outcome": "cancelled" }),
        }
    }

    fn read_models(&mut self, opts: &Value) {
        let Some(arr) = opts.as_array() else { return };
        for o in arr {
            if o["id"].as_str() != Some("model") && o["category"].as_str() != Some("model") {
                continue;
            }
            self.model_cfg = o["id"].as_str().unwrap_or("model").to_string();
            let list: Vec<String> = o["options"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x["value"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            // nombre visible de cada modelo (opencode y los motores v2 mandan "name")
            if let Some(opts) = o["options"].as_array() {
                for x in opts {
                    if let (Some(v), Some(n)) = (x["value"].as_str(), x["name"].as_str()) {
                        note_model_name(v, n);
                    }
                }
            }
            if !list.is_empty() {
                self.models = list;
            }
            if let Some(cur) = o["currentValue"].as_str() {
                // Kiro repite el modelo de la sesion en cada config_option_update y lo deja en "auto"
                // al cambiar de modo o al crear otra sesion. Si el usuario ya eligio un modelo, su
                // eleccion manda: antes cualquier aviso de Kiro cambiaba el modelo (y la barra) solo.
                if self.chosen.is_none() || self.chosen.as_deref() == Some(cur) {
                    self.model = cur.to_string();
                    set_label(cur);
                }
            }
        }
    }

    fn read_efforts(&mut self, opts: &Value) {
        self.efforts.clear();
        self.effort.clear();
        if let Some(arr) = opts.as_array() {
            for o in arr {
                if o["category"].as_str() == Some("thought_level")
                    || o["id"].as_str() == Some(ext::effort_id())
                {
                    self.effort_cfg = o["id"].as_str().unwrap_or(ext::effort_id()).to_string();
                    self.efforts = o["options"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x["value"].as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(cur) = o["currentValue"].as_str() {
                        self.effort = cur.to_string();
                    }
                }
            }
        }
        // Sin niveles de pensamiento el modelo no tiene thinking nativo: el preamble lo manda
        // a razonar con la herramienta think.
        NO_THINKING.store(self.efforts.is_empty(), Ordering::SeqCst);
        set_effort_label(&self.effort);
    }

    fn set_effort(&mut self, sid: &str, value: &str) -> Result<(), String> {
        self.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": self.effort_cfg, "value": value }),
        )?;
        self.effort = value.to_string();
        self.chosen_effort = Some(value.to_string());
        set_effort_label(value);
        Ok(())
    }

    // ----- modelo -----

    fn set_model(&mut self, sid: &str, value: &str) -> Result<(), String> {
        let first = self.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": self.model_cfg, "value": value }),
        );
        if first.is_err() {
            self.request(
                "session/set_model",
                json!({ "sessionId": sid, "modelId": value }),
            )?;
        }
        self.model = value.to_string();
        self.chosen = Some(value.to_string());
        // Una eleccion explicita (F2, /model o la vuelta tras un rechazo) manda sobre el respaldo.
        self.restore_model = None;
        self.turn_fallback_label = false;
        if let Ok(r) = &first {
            self.read_efforts(&r["configOptions"]);
        } else {
            self.read_efforts(&Value::Null);
        }
        if let Some(e) = self.chosen_effort.clone() {
            if self.efforts.contains(&e) {
                let _ = self.set_effort(sid, &e);
            }
        }
        set_label(value);
        Ok(())
    }

    /// Modelo con el que va la conversacion: el que eligio el usuario o el de la sesion que ya
    /// estaba abierta. Kiro crea cada sesion nueva en "auto" (y el cambio de modo tambien lo deja
    /// en auto), asi que hay que volver a ponerlo o compactar cambia de modelo.
    fn pinned_model(&self) -> Option<String> {
        self.chosen
            .clone()
            .or_else(|| Some(self.model.clone()).filter(|m| !m.is_empty()))
    }

    /// Pone `model` en la sesion y, si no se puede, lo avisa en vez de dejarlo cambiar en silencio.
    /// Devuelve el modelo con el que se quedo la sesion.
    fn keep_model(&mut self, sid: &str, model: &str) -> String {
        let actual = self.model.clone();
        if actual == model {
            // Ya coincide: se fija igual, para que ni un config_option_update ni la proxima sesion
            // lo devuelvan a auto.
            self.chosen = Some(model.to_string());
            return actual;
        }
        match self.set_model(sid, model) {
            Ok(()) => model.to_string(),
            Err(e) => {
                say!(
                    "  {AMBER}\u{21b3}{RST} {DIM}la sesi\u{f3}n qued\u{f3} en {}\u{2026} y no pude poner el modelo {model}: {e}{RST}\n",
                    if actual.is_empty() { "sin modelo" } else { actual.as_str() }
                );
                actual
            }
        }
    }
}

fn new_session(acp: &mut Acp) -> Result<String, String> {
    // El modelo se fija antes de pedir la sesion: Kiro la crea en auto y acp.model va a cambiar.
    let wanted = acp.pinned_model();
    ext::reset_tokens();
    set_real_ctx(None);
    // Ciclo nuevo: se vuelve a poder anticipar y guardar el checkpoint en engram.
    PRE_SAVED.store(false, Ordering::SeqCst);
    TURN_GROWTH.store(0, Ordering::SeqCst);
    let cwd = env::current_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let res = acp.request(
        "session/new",
        json!({ "cwd": cwd, "mcpServers": ext::servers(&cwd) }),
    )?;
    if env::var_os("JARVIS_DUMP").is_some() {
        let _ = fs::write(env::temp_dir().join("jarvis_session.json"), res.to_string());
    }
    let sid = res["sessionId"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "session/new no devolvió sessionId".to_string())?;
    if let Some(a) = ext::agent_mode() {
        let _ = acp.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": "mode", "value": a }),
        );
        // espera a que Kiro conecte el servidor jarvis (tarda unos 200 ms); sin esto el primer mensaje no ve sus herramientas
        thread::sleep(Duration::from_millis(2000));
    }
    acp.read_models(&res["configOptions"]);
    // Con un agente (motor v2) Kiro manda los modelos en "models" y no manda configOptions.
    if let Some(ms) = res["models"]["availableModels"].as_array() {
        acp.models = ms
            .iter()
            .filter_map(|x| x["modelId"].as_str().map(String::from))
            .collect();
        for x in ms {
            if let (Some(v), Some(n)) = (x["modelId"].as_str(), x["name"].as_str()) {
                note_model_name(v, n);
            }
        }
        if let Some(cur) = res["models"]["currentModelId"].as_str() {
            acp.model = cur.to_string();
        }
    }
    acp.read_efforts(&res["configOptions"]);
    // Kiro a veces manda la lista de modelos despues de crear la sesion: si falta, se espera y se vuelve a pedir.
    for _ in 0..3 {
        if !acp.models.is_empty() || !ext::kiro() {
            break;
        }
        thread::sleep(Duration::from_millis(1500));
        let mode = ext::agent_mode().unwrap_or("vibe");
        if let Ok(r) = acp.request(
            "session/set_config_option",
            json!({ "sessionId": sid, "configId": "mode", "value": mode }),
        ) {
            acp.read_models(&r["configOptions"]);
            if r["configOptions"].is_array() {
                acp.read_efforts(&r["configOptions"]);
            }
        }
    }
    ext::mark_session();
    if let Some(c) = wanted {
        // Compactar (o reiniciar por MCP) pasa por aqui: sin esto la sesion nueva se quedaba en auto.
        let kept = acp.keep_model(&sid, &c);
        acp.model = kept;
    }
    set_label(&acp.model.clone());
    if REVIEW.load(Ordering::SeqCst) {
        // La revision previa vive en el thinking: si el nivel actual es bajo, se sube (una vez por sesion).
        let nivel = acp.effort.to_lowercase();
        let subir = matches!(nivel.as_str(), "" | "low" | "medium" | "auto");
        if subir {
            if let Some(lv) = ["high", "xhigh", "max"]
                .iter()
                .find(|lv| acp.efforts.iter().any(|e| e.eq_ignore_ascii_case(lv)))
                .copied()
            {
                if acp.set_effort(&sid, lv).is_ok() {
                    say!("  {DIM}thinking en {lv}: asi planifica y repasa antes de entregar{RST}");
                }
            }
        }
    }
    Ok(sid)
}

fn start(auto_yes: bool) -> Result<(Acp, String), String> {
    let mut acp = Acp::spawn(auto_yes)?;
    let methods = initialize(&mut acp)?;
    let sid = match new_session(&mut acp) {
        Err(e) if e.contains("-32000") => {
            authenticate(&mut acp, &methods)?;
            new_session(&mut acp)?
        }
        r => r?,
    };
    Ok((acp, sid))
}

/// initialize del protocolo ACP. Devuelve los metodos de login que anuncia el agente.
fn initialize(acp: &mut Acp) -> Result<Value, String> {
    let initialized = acp.request(
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": client_capabilities(),
            "clientInfo": { "name": "jarvis-code", "title": "Real CLI", "version": env!("CARGO_PKG_VERSION") }
        }),
    )?;
    acp.image_prompts = initialized["agentCapabilities"]["promptCapabilities"]["image"]
        .as_bool()
        .unwrap_or(false);
    Ok(initialized["authMethods"].clone())
}

fn client_capabilities() -> Value {
    json!({
        "fs": { "readTextFile": true, "writeTextFile": true },
        "terminal": true,
        "session": { "compaction": {} }
    })
}

/// Login que hace el propio agente (navegador o clave del entorno), tras un auth_required.
fn authenticate(acp: &mut Acp, methods: &Value) -> Result<(), String> {
    let id = ext::auth_method(methods).ok_or_else(|| {
        format!(
            "{} pide iniciar sesión y no ofrece login por ACP",
            ext::backend_name()
        )
    })?;
    say!(
        "  {DIM}iniciando sesión en {} ({id}); si se abre el navegador, termina allí{RST}",
        ext::backend_name()
    );
    acp.request("authenticate", json!({ "methodId": id }))?;
    Ok(())
}

/// real login <motor>: el login de terminal del motor, o el de ACP si el motor no tiene uno.
fn login(key: &str) -> Result<(), String> {
    let key = ext::check_backend(key)?;
    ext::use_backend(key);
    match ext::login_command(key) {
        Some((bins, args)) => run_login(bins, &args),
        None => {
            let mut acp = Acp::spawn(false)?;
            let methods = initialize(&mut acp)?;
            authenticate(&mut acp, &methods)
        }
    }
}

fn run_login(bins: Vec<PathBuf>, args: &[String]) -> Result<(), String> {
    let mut last = "no encontré el comando de login".to_string();
    for bin in bins {
        match Command::new(&bin)
            .envs(ext::backend_env())
            .args(args)
            .status()
        {
            Ok(s) if s.success() => return Ok(()),
            Ok(s) => {
                return Err(format!(
                    "{} {} terminó con {s}",
                    bin.display(),
                    args.join(" ")
                ))
            }
            Err(e) => last = format!("{}: {e}", bin.display()),
        }
    }
    Err(last)
}

/// Lista de motores para elegir; devuelve la clave elegida.
fn pick_backend(title: &str) -> Option<&'static str> {
    let keys = ext::backend_keys();
    let cur = keys.iter().position(|k| *k == ext::backend()).unwrap_or(0);
    pick(title, &ext::backend_lines(), cur).map(|i| keys[i])
}

/// Cambios de configuracion que vio el vigilante (skills, agentes, steering, AGENTS.md, mcp.json):
/// se aplican al empezar el siguiente mensaje. El contexto se rehace entero y los servidores MCP
/// nuevos ya llegan al motor por tools/list_changed, asi que nunca hace falta reiniciar la sesion.
fn apply_config_changes() {
    let flag = ext::take_flag();
    if flag == 0 {
        return;
    }
    PREAMBLE.store(true, Ordering::SeqCst);
    let what = if flag >= 2 {
        "servidores MCP, skills y agentes"
    } else {
        "skills, agentes y contexto"
    };
    hud::system(&format!(
        "\u{21bb} configuraci\u{f3}n recargada sin reiniciar ({what})"
    ));
}

fn prompt(acp: &mut Acp, sid: &mut String, text: &str) -> Result<(), String> {
    ext::set_sid(sid);
    let external = !ext::is_internal(text);
    if external {
        // Un Esc del turno anterior no debe matar el trabajo nuevo.
        mcp::set_cancel(&my_key(), false);
        apply_config_changes();
        if let Err(error) = tasklist::begin_turn(&my_key()) {
            say_err!("{RED}error al iniciar la lista de tareas:{RST} {error}\n");
        }
    }
    let extra = match ext::user_prompt(text) {
        Ok(e) => e,
        Err(why) => {
            say!("  {RED}\u{2717}{RST} {DIM}hook UserPromptSubmit bloque\u{f3} el mensaje: {why}{RST}\n");
            return Ok(());
        }
    };
    let images = if external {
        clipboard::take()
    } else {
        Vec::new()
    };
    if !images.is_empty() && !acp.image_prompts {
        return Err("el agente ACP conectado no admite imagenes en el prompt".to_string());
    }
    let t0 = std::time::Instant::now();
    // Kiro dejo la sesion en el modelo de respaldo tras un rechazo: cada mensaje del usuario
    // vuelve a empezar con el modelo que eligio (los seguimientos automaticos no).
    if external {
        if let Some(m) = acp.restore_model.take() {
            restore_after_fallback(acp, sid, &m);
        }
    }
    acp.turn_refused = false;
    let guarded_text = if external {
        format!("{text}\n\n{}", tasklist::context(&my_key()))
    } else {
        text.to_string()
    };
    ext::turn_start();
    prompt_work(acp, sid, &guarded_text, &extra, &images)?;
    md_flush();
    // Rechazado sin modelo de respaldo: los seguimientos automaticos llevarian el mismo contexto
    // y se rechazarian igual (antes salian 3 revisiones autonomas rechazadas por mensaje).
    if external && !acp.turn_refused {
        let mut active = false;
        for _ in 0..3 {
            if CANCEL.load(Ordering::SeqCst) || acp.turn_refused {
                break;
            }
            let Some(why) = ext::stop_hook(active) else {
                break;
            };
            say!(
                "  {AMBER}\u{21b3}{RST} {DIM}hook Stop: sigue trabajando ({}){RST}\n",
                why.chars().take(120).collect::<String>()
            );
            active = true;
            ext::turn_start();
            prompt_work(acp, sid, &format!("[Stop hook] {why}"), "", &[])?;
            md_flush();
        }
        for round in 1..=8 {
            if CANCEL.load(Ordering::SeqCst) || acp.turn_refused {
                break;
            }
            let pending = match tasklist::unfinished(&my_key()) {
                Ok(items) => items,
                Err(error) => {
                    say_err!("{RED}error al leer la lista de tareas:{RST} {error}\n");
                    break;
                }
            };
            if pending.is_empty() {
                break;
            }
            let names = pending
                .iter()
                .map(|item| item.content.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            say!("  {AMBER}\u{21b3}{RST} {DIM}lista: sigue trabajando ({round}/8): {names}{RST}\n");
            ext::turn_start();
            let follow = format!("[Control de tareas de Real] Aun quedan tareas sin cerrar (pending, in_progress o review): {names}. Continua ahora, verifica lo que este en review con comandos reales, actualiza todo al terminar cada parte y no respondas hasta completarlas todas.");
            prompt_work(acp, sid, &follow, "", &[])?;
            md_flush();
        }
        if !CANCEL.load(Ordering::SeqCst) && !acp.turn_refused {
            if let Ok(items) = tasklist::unfinished(&my_key()) {
                if !items.is_empty() {
                    say!("  {RED}\u{2717}{RST} {DIM}Real detuvo la respuesta porque la lista aun tiene {} tareas pendientes{RST}\n", items.len());
                }
            }
        }
        if AUTO.load(Ordering::SeqCst) {
            for round in 1..=AUTO_ROUNDS {
                if CANCEL.load(Ordering::SeqCst) || acp.turn_refused {
                    break;
                }
                say!("  {DIM}autonomo: comprobando que no quede nada pendiente ({round}/{AUTO_ROUNDS}){RST}");
                ext::capture_start();
                ext::turn_start();
                prompt_work(acp, sid, AUTO_CHECK, "", &[])?;
                md_flush();
                let said = ext::capture_take();
                if said.trim_end().ends_with("AUTONOMO_OK") {
                    break;
                }
                if round == AUTO_ROUNDS {
                    say!("  {AMBER}\u{21b3}{RST} {DIM}autonomo: tras {AUTO_ROUNDS} revisiones sigue sin confirmar que todo este hecho{RST}\n");
                }
            }
        }
        if t0.elapsed().as_secs() >= 30 {
            ext::notify("idle", "Real CLI termin\u{f3} una tarea larga");
        }
    }
    Ok(())
}

struct Watch {
    done: Arc<AtomicBool>,
    compact: Arc<AtomicBool>,
    h: Option<thread::JoinHandle<()>>,
}

// Mientras Kiro trabaja, Esc manda session/cancel. JARVIS_AUTOCANCEL=<segundos> simula la pulsacion (para pruebas).
fn start_watch(stdin: Arc<Mutex<ChildStdin>>, sid: &str, monitor_context: bool) -> Watch {
    CANCEL.store(false, Ordering::SeqCst);
    let done = Arc::new(AtomicBool::new(false));
    let compact = Arc::new(AtomicBool::new(false));
    let auto = env::var("JARVIS_AUTOCANCEL")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok());
    if auto.is_none() && !io::stdin().is_terminal() && !monitor_context {
        return Watch {
            done,
            compact,
            h: None,
        };
    }
    let (d, c, sid) = (done.clone(), compact.clone(), sid.to_string());
    let h = thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let mut last_poll = std::time::Instant::now();
        while !d.load(Ordering::SeqCst) {
            // Kiro escribe contextUsage en messages.jsonl mientras trabaja, asi que la medida real
            // se puede refrescar dentro del turno. Sin esto el vigilante solo veia la estimacion
            // por caracteres (topada a un cuarto de la ventana) y el turno seguia hasta que Kiro
            // rechazaba el prompt por no caber: el autocompact nunca saltaba a tiempo.
            if monitor_context && last_poll.elapsed() >= Duration::from_secs(2) {
                last_poll = std::time::Instant::now();
                refresh_usage(&sid);
                // Con la medida fresca ya se sabe si el contexto va a llegar al limite.
                pre_save_if_soon(&sid);
            }
            let mut esc = auto.map_or(false, |s| t0.elapsed().as_secs_f64() >= s);
            if hud::on() {
                // Con la pantalla completa el teclado lo lee hud.rs; aqui solo se mira si pulsaron Esc.
                esc |= hud::take_esc();
                thread::sleep(Duration::from_millis(60));
            } else if ASKING.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(100));
            } else if event::poll(Duration::from_millis(100)).unwrap_or(false) {
                if let Ok(Event::Key(k)) = event::read() {
                    if k.code == KeyCode::Esc && k.kind == KeyEventKind::Press {
                        esc = true;
                    }
                }
            }
            let user_cancel = esc && !CANCEL.swap(true, Ordering::SeqCst);
            let context_full = !user_cancel
                && monitor_context
                && auto_compact_due()
                && !c.swap(true, Ordering::SeqCst);
            if user_cancel || context_full {
                if user_cancel {
                    // Esc tambien para al equipo: sus compañeros trabajan en procesos aparte.
                    team::cancel_all(&my_key(), "cancelado por el usuario (Esc)");
                    // Y a lo que corre dentro de las herramientas (comandos, scripts): el motor
                    // cancela su turno, pero no puede matar solo un proceso ya lanzado.
                    mcp::set_cancel(&my_key(), true);
                }
                let msg = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": sid } });
                if let Ok(mut g) = stdin.lock() {
                    let _ = writeln!(g, "{msg}");
                    let _ = g.flush();
                }
                SPIN.store(false, Ordering::SeqCst);
                if hud::on() {
                    if context_full {
                        hud::compacting();
                    } else {
                        hud::cancelling();
                    }
                    continue;
                }
                let _g = IO_LOCK.lock();
                let label = if context_full {
                    "compactando contexto..."
                } else {
                    "cancelando..."
                };
                print!("\r\x1b[2K  {DIM}{label}{RST}");
                io::stdout().flush().ok();
            }
        }
    });
    Watch {
        done,
        compact,
        h: Some(h),
    }
}

fn stop_watch(w: Watch) -> bool {
    w.done.store(true, Ordering::SeqCst);
    if let Some(h) = w.h {
        let _ = h.join();
    }
    // El turno termino: se retira la marca de cancelacion para que el siguiente trabajo corra.
    mcp::set_cancel(&my_key(), false);
    w.compact.load(Ordering::SeqCst)
}

fn prompt_blocks(text: &str, images: &[clipboard::Attachment]) -> Vec<Value> {
    let mut blocks = vec![json!({ "type": "text", "text": text })];
    blocks.extend(images.iter().map(|image| {
        json!({
            "type": "image",
            "mimeType": image.mime_type,
            "data": image.data,
        })
    }));
    blocks
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptEnd {
    Complete,
    AutoCompact,
}

/// Vuelve al modelo que eligio el usuario despues de que Kiro fijara la sesion en el modelo de
/// respaldo por un rechazo. Si el modelo vuelve a rechazar, Kiro repite el turno con el respaldo.
fn restore_after_fallback(acp: &mut Acp, sid: &str, model: &str) {
    let fallback = acp.model.clone();
    match acp.set_model(sid, model) {
        Ok(()) => say!(
            "  {DIM}\u{21b3} vuelvo a {} (el turno anterior lo termin\u{f3} {} tras un rechazo){RST}",
            model_display(model),
            model_display(&fallback)
        ),
        Err(e) => say!(
            "  {AMBER}\u{21b3}{RST} {DIM}no pude volver a {}: {e}; la sesi\u{f3}n sigue en {}{RST}",
            model_display(model),
            model_display(&fallback)
        ),
    }
}

fn prompt_once(
    acp: &mut Acp,
    sid: &str,
    text: &str,
    extra: &str,
    images: &[clipboard::Attachment],
    monitor_context: bool,
) -> Result<PromptEnd, String> {
    acp.refusal_shown = false;
    // Marca para /rewind: lo que escriban write/edit en este turno se puede deshacer.
    snapshot::turn_boundary(text);
    status::set("busy", &model_label());
    let composed = compose(text);
    let composed = ext::with_hooks(composed, extra);
    let text = composed.as_str();
    ext::add_chars(text.len());
    if let Ok(mut g) = THOUGHT.lock() {
        g.clear();
    }
    hud::reasoning("");
    // Crecimiento del ultimo turno: con el se anticipa si el siguiente llegara al limite.
    let ctx_before = ctx_used();
    say!();
    if hud::on() {
        hud::busy_start("pensando\u{2026}", true);
    } else {
        print!("  {DIM}⠋ pensando…{RST}");
        io::stdout().flush().ok();
        start_spinner();
    }
    acp.thinking = true;
    acp.at_line_start = false;
    LIVE_ON.store(true, Ordering::SeqCst);
    let watch = start_watch(acp.stdin.clone(), sid, monitor_context);
    let res = acp.request(
        "session/prompt",
        json!({ "sessionId": sid, "prompt": prompt_blocks(text, images) }),
    );
    thread::sleep(Duration::from_millis(400));
    LIVE_ON.store(false, Ordering::SeqCst);
    acp.begin_output();
    md_flush();
    hud::busy_end();
    if !acp.at_line_start {
        say!();
        acp.at_line_start = true;
    }
    say!();
    let compact = stop_watch(watch);
    // Respaldo solo para este turno: Kiro vuelve sola al modelo de la sesion, la barra tambien.
    if std::mem::take(&mut acp.turn_fallback_label) {
        set_label(&acp.model.clone());
    }
    refresh_usage(sid);
    status::set("idle", "turno terminado");
    if monitor_context {
        TURN_GROWTH.store(ctx_used().saturating_sub(ctx_before), Ordering::SeqCst);
    }
    // Aunque el turno acabe justo antes del limite, el estado queda guardado antes de compactar.
    pre_save_if_soon(sid);
    if compact {
        return Ok(PromptEnd::AutoCompact);
    }
    let res = res?;
    if let Some(r) = res["stopReason"].as_str() {
        if r == "refusal" {
            acp.turn_refused = true;
            if !std::mem::take(&mut acp.refusal_shown) {
                let line = refusal::terminal_line(
                    &refusal::Refusal::default(),
                    &model_display(&model_label()),
                );
                say!("  {RED}\u{2717}{RST} {DIM}{line}{RST}\n");
            }
        } else if r != "end_turn" {
            say!(
                "  {DIM}{}{RST}\n",
                if r == "cancelled" {
                    "cancelado, escribe otro mensaje".to_string()
                } else {
                    format!("[fin: {r}]")
                }
            );
        }
    }
    Ok(PromptEnd::Complete)
}

const COMPACT_CONTINUE: &str = "[Real autocompact] Continue exactly where the interrupted turn stopped. Use the retained summary and task list, and do not repeat completed work.";
const LIMIT_CONTINUE: &str = "[Real] The context monitor interrupted the turn, but this session still fits in the model. Continue exactly where you stopped and do not repeat completed work.";

// Veces que se reintenta compactar antes de rendirse, y veces que se sigue el turno sin compactar
// porque la medida fresca esta claramente por debajo del limite (Kiro compacto sola mientras corria
// el turno).
const COMPACT_ATTEMPTS: usize = 2;
const SKIP_ATTEMPTS: usize = 1;

/// Que hacer cuando el vigilante corta el turno por el limite de contexto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterLimit {
    /// Compactar (y continuar en la sesion nueva).
    Compact,
    /// La medida fresca esta claramente por debajo del limite: seguir el turno en la misma sesion.
    Resume,
    /// Rendirse con un error tras varios intentos.
    GiveUp,
}

/// Que hacer tras un corte del vigilante. `fresh`/`limit`: medida recien refrescada y limite de
/// autocompactacion. `skipped`/`failed`: reanudaciones y compactaciones fallidas ya hechas.
///
/// Decidir solo con `fresh` dejaba el turno sin compactar nunca: `refresh_usage` vuelve a fijar la
/// estimacion justo despues del corte, borrando el crecimiento que disparo el aviso, asi que la
/// medida fresca sale un poco por debajo del limite, el turno se reanudaba, volvia a cortarse y
/// terminaba en error ("aunque la medida real no lo alcanza"). Ahora un corte por limite compacta
/// siempre; solo se reanuda, una vez, si la medida fresca esta claramente por debajo.
fn after_limit(fresh: usize, limit: usize, skipped: usize, failed: usize) -> AfterLimit {
    let clearly_below = limit > 0 && fresh.saturating_mul(2) < limit;
    if failed >= COMPACT_ATTEMPTS {
        AfterLimit::GiveUp
    } else if skipped < SKIP_ATTEMPTS && clearly_below {
        AfterLimit::Resume
    } else {
        AfterLimit::Compact
    }
}

fn prompt_work(
    acp: &mut Acp,
    sid: &mut String,
    text: &str,
    extra: &str,
    images: &[clipboard::Attachment],
) -> Result<(), String> {
    let mut first = true;
    let mut resume = COMPACT_CONTINUE;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    loop {
        let end = if first {
            prompt_once(acp, sid, text, extra, images, true)?
        } else {
            prompt_once(acp, sid, resume, "", &[], true)?
        };
        match end {
            PromptEnd::Complete => {
                auto_compact(acp, sid, false);
                return Ok(());
            }
            PromptEnd::AutoCompact => {
                say!("  {AMBER}↳{RST} {DIM}se alcanzó el límite durante el turno{RST}");
                // El corte lo decidio el vigilante midiendo el contexto (medida real + lo que crecio
                // el turno). Volver a medir aqui no puede decidir nada: refresh_usage() acaba de
                // reajustar la estimacion, asi que la medida fresca sale justo por debajo del limite y
                // el turno se reanudaba, se volvia a cortar y terminaba en error sin compactar nunca.
                // Por eso un corte por limite compacta (forzado); solo se reanuda si la medida fresca
                // esta claramente por debajo, senal de que Kiro compacto sola.
                match after_limit(ctx_used(), autocompact_limit(), skipped, failed) {
                    AfterLimit::Resume => {
                        skipped += 1;
                        resume = LIMIT_CONTINUE;
                        say!(
                            "  {AMBER}↳{RST} {DIM}el contexto real ({}) está muy por debajo del límite ({}), como si Kiro ya hubiera compactado; sigo el turno sin compactar{RST}",
                            fmt_tokens(ctx_used()),
                            fmt_tokens(autocompact_limit())
                        );
                    }
                    AfterLimit::Compact => {
                        say!("  {DIM}compactando y continuando automáticamente{RST}");
                        if auto_compact(acp, sid, true) {
                            // Compactada: la continuacion va en la sesion nueva con el resumen.
                            resume = COMPACT_CONTINUE;
                            first = false;
                            continue;
                        }
                        failed += 1;
                        resume = LIMIT_CONTINUE;
                        say!("  {AMBER}↳{RST} {DIM}no pude compactar el contexto; sigo el turno en la misma sesión{RST}");
                    }
                    AfterLimit::GiveUp => {
                        return Err(format!(
                            "el turno se cortó por el límite de contexto y no pude compactar tras {COMPACT_ATTEMPTS} intentos; escribe /compact o sube /autocompact"
                        ));
                    }
                }
                first = false;
            }
        }
    }
}

// Compacta sola la conversacion al llegar al limite (JARVIS_AUTOCOMPACT cambia el limite, 0 lo apaga).
// Mide con los tokens que reporta Kiro, asi un cambio a un modelo con menos ventana tambien la dispara.
fn reaches_compaction_limit(used: usize, limit: usize) -> bool {
    limit > 0 && used >= limit
}

fn auto_compact_due() -> bool {
    reaches_compaction_limit(ctx_used(), autocompact_limit())
}

/// Compacta la conversacion y pasa a una sesion nueva. `forced` la ejecuta aunque la medida actual
/// ya no llegue al limite: lo usa el vigilante, que acaba de cortar el turno por el limite y no debe
/// contradecirse al volver a medir.
///
/// Un cambio en mcp.json ya no obliga a reiniciar la sesion: el servidor local reconstruye los
/// servidores y avisa con tools/list_changed, asi que aqui solo se rehace el contexto.
fn auto_compact(acp: &mut Acp, sid: &mut String, forced: bool) -> bool {
    let limit = autocompact_limit();
    let used = ctx_used();
    if ext::take_flag() >= 1 {
        PREAMBLE.store(true, Ordering::SeqCst);
    }
    if !forced && !reaches_compaction_limit(used, limit) {
        return false;
    }
    if let Some(why) = ext::pre_compact("auto") {
        say_err!(
            "{RED}\u{2717}{RST} hook PreCompact bloque\u{f3} la autocompactaci\u{f3}n: {why}\n"
        );
        return false;
    }
    say!(
        "  {DIM}contexto en unos {} de {} tokens (l\u{ed}mite {}), compactando solo...{RST}",
        fmt_tokens(used),
        fmt_tokens(ctx_window()),
        fmt_tokens(limit)
    );
    if compact_session(acp, sid, "") {
        say!("  {GREEN}\u{2713}{RST} {DIM}conversacion compactada sola en una sesion nueva{RST}\n");
        true
    } else {
        false
    }
}

const SUMMARY_ASK: &str = "Write a complete handoff document for a new session of this project, in the user's language. It is the ONLY thing the new session will keep, so be exhaustive and concrete: never drop file paths, names, commands, error messages or decisions, and do not summarize away detail. Use these sections:\n## Goal\n## Instructions (preferences, constraints, conventions and rules the user gave)\n## Architecture and decisions (what was chosen, why, and what was discarded)\n## Discoveries (gotchas, API/config behavior, bugs and how they were diagnosed)\n## Accomplished (everything done, exact files and what changed in each)\n## Current state (what works, what is half done, where the code is)\n## Next steps (exact pending tasks, in order)\n## Relevant files (path - role in the project)\n## Commands (build, test and run commands that work, with their exact output when relevant). Do not use tools.";

/// Resume la conversacion y pasa a una sesion nueva que lleva el resumen. Devuelve false si no pudo.
///
/// Primero se le pide el resumen a la propia sesion, que tiene todo el contexto. Si ya no cabe en la
/// ventana del modelo (por ejemplo tras pasar de un modelo de 1M a auto) esa peticion falla o vuelve
/// vacia: entonces, como hacen pi y opencode, el resumen lo escribe una sesion aparte a partir del
/// historial recortado. Si tambien falla, la sesion nueva lleva el final del historial tal cual.
fn compact_session(acp: &mut Acp, sid: &mut String, extra: &str) -> bool {
    let old = sid.clone();
    ext::capture_start();
    let first = prompt_once(acp, &old, &format!("{SUMMARY_ASK} {extra}"), "", &[], false);
    let mut sum = ext::capture_take();
    if CANCEL.load(Ordering::SeqCst) {
        say!("  {DIM}compactaci\u{f3}n cancelada{RST}\n");
        return false;
    }
    if sum.trim().is_empty() {
        let why = match &first {
            Err(e) => e.chars().take(160).collect::<String>(),
            Ok(_) => "respuesta vac\u{ed}a".to_string(),
        };
        say!("  {AMBER}\u{21b3}{RST} {DIM}la sesi\u{f3}n no pudo resumirse ({why}); la resumo desde su historial en una sesi\u{f3}n aparte{RST}");
        let budget = summary_budget(ctx_window());
        let Some(log) = session_tail(&old, (budget as u64 * 4).max(4 << 20)) else {
            say_err!("{RED}error:{RST} no encontr\u{e9} el historial de la sesi\u{f3}n {old}\n");
            return false;
        };
        let (head, tail) = transcript(&log, budget);
        if tail.trim().is_empty() {
            say_err!("{RED}error:{RST} el historial de la sesi\u{f3}n est\u{e1} vac\u{ed}o, no hay nada que compactar\n");
            return false;
        }
        match new_session(acp) {
            Ok(s) => *sid = s,
            Err(e) => {
                say_err!("{RED}error:{RST} {e}\n");
                return false;
            }
        }
        ext::capture_start();
        let ask = format!("{SUMMARY_ASK} {extra}\nThe conversation is not in your context: it is the transcript below, oldest first. The first request is the original goal; older turns between it and the rest were cut.\n\n<transcript>\n{head}\n[...]\n{tail}\n</transcript>");
        let _ = prompt_once(acp, sid.as_str(), &ask, "", &[], false);
        sum = ext::capture_take();
        if sum.trim().is_empty() {
            say!("  {AMBER}\u{21b3}{RST} {DIM}tampoco sali\u{f3} el resumen; la sesi\u{f3}n nueva lleva el final del historial{RST}");
            let raw: String = tail
                .chars()
                .rev()
                .take(24_000)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            sum = format!("(Automatic summary failed. Original request and the end of the transcript follow.)\n{head}\n[...]\n{raw}");
        }
    }
    // Antes de que la compactacion cambie de sesion, todo el resumen queda en memoria persistente.
    save_in_engram(&old, &sum);
    save_history_in_engram(&old);
    match new_session(acp) {
        Ok(s) => {
            *sid = s;
            PREAMBLE.store(true, Ordering::SeqCst);
            // A la sesion nueva solo va el resumen acotado: el completo ya esta en engram.
            let carry = carry_from_summary(&sum);
            if carry.trim().is_empty() {
                ext::set_carry("");
            } else {
                say!(
                    "  {DIM}la sesion nueva lleva el resumen acotado ({} car.); el completo queda en engram{RST}\n",
                    carry.chars().count()
                );
                ext::set_carry(&format!(
                    "# Summary of the previous conversation (compacted)\n{carry}"
                ));
            }
            true
        }
        Err(e) => {
            say_err!("{RED}error:{RST} {e}\n");
            false
        }
    }
}

/// Guarda en engram el resumen y el estado del turno justo antes de cambiar de sesion. Nunca
/// bloquea la compactacion: si engram no esta o falla, avisa y se sigue igual.
fn save_in_engram(sid: &str, summary: &str) {
    if !engram::available() {
        say!("  {DIM}engram no esta instalado; el resumen solo queda en la sesion nueva{RST}\n");
        return;
    }
    say!("  {DIM}guardando el resumen en engram antes de compactar\u{2026}{RST}");
    match engram::save_summary(&engram_note(sid, summary)) {
        Ok(text) => {
            let text: String = text.trim().chars().take(160).collect();
            say!(
                "  {GREEN}\u{2713}{RST} {DIM}guardado en engram{}{RST}\n",
                if text.is_empty() {
                    String::new()
                } else {
                    format!(": {text}")
                }
            );
        }
        Err(why) => {
            say!("  {AMBER}\u{21b3}{RST} {DIM}no pude guardar el resumen en engram: {why}{RST}\n")
        }
    }
}

/// Caracteres de historial crudo que se guardan ADEMAS del resumen en engram. Por defecto 0: no se
/// vuelca la conversacion entera, solo lo importante (resumen + checkpoint). Con
/// JARVIS_ENGRAM_HISTORY=<caracteres> se guarda tambien el historial legible en partes.
fn engram_history_budget() -> usize {
    env::var("JARVIS_ENGRAM_HISTORY")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
}

/// Caracteres del resumen que pasan a la sesion nueva (0 = sin resumen). El resumen completo se
/// queda en engram: aqui solo entra lo justo para seguir sin llenar el contexto otra vez.
fn carry_budget() -> usize {
    env::var("JARVIS_CARRY_CHARS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(12_000)
}

/// Recorta el resumen para la sesion nueva: principio (objetivo, instrucciones, arquitectura) y
/// final (estado actual, pasos siguientes, archivos y comandos). El resto ya esta en engram.
fn carry_from_summary(summary: &str) -> String {
    let max = carry_budget();
    let s = summary.trim();
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head = max * 2 / 5;
    let tail = max - head;
    let mut out = clip_chars(s, head);
    out.push_str("\n[...]\n");
    out.push_str(&clip_last_chars(s, tail));
    out.push_str(
        "\n(Resumen completo e historial de la sesion en engram: mem_search / mem_context)",
    );
    out
}

fn clip_last_chars(s: &str, n: usize) -> String {
    let total = s.chars().count();
    if total <= n {
        return s.to_string();
    }
    s.chars().skip(total - n).collect()
}

/// Al compactar guarda en engram el historial legible de TODA la sesion: peticiones, respuestas y
/// llamadas a herramientas (las salidas van recortadas). Va en partes porque engram trunca cada
/// observacion a 50 KB. Es lo que permite recuperar el contexto del proyecto con mem_search.
fn save_history_in_engram(sid: &str) {
    let budget = engram_history_budget();
    if budget == 0 || !engram::available() {
        return;
    }
    let len = session_len(sid);
    if len == 0 {
        return;
    }
    let Some(log) = session_tail(sid, len) else {
        return;
    };
    let history = readable_history(&log, budget);
    if history.trim().is_empty() {
        return;
    }
    let text = format!(
        "Historial de la sesion {sid} guardado antes de compactar.\n\n{}\n\n{history}",
        engram_state(sid)
    );
    let parts = chunks_by_bytes(&text, 45_000);
    let total = parts.len();
    let items: Vec<(String, String)> = parts
        .into_iter()
        .enumerate()
        .map(|(i, part)| {
            (
                format!(
                    "Real CLI: historial de la sesion antes de compactar (parte {}/{total})",
                    i + 1
                ),
                part,
            )
        })
        .collect();
    say!(
        "  {DIM}guardando el historial completo en engram ({} parte/s, ~{} caracteres)\u{2026}{RST}",
        total,
        fmt_tokens(history.len())
    );
    match engram::save_observations(&items, "manual") {
        Ok(n) => {
            say!("  {GREEN}\u{2713}{RST} {DIM}historial guardado en engram ({n} partes){RST}\n")
        }
        Err(why) => {
            say!("  {AMBER}\u{21b3}{RST} {DIM}no pude guardar el historial en engram: {why}{RST}\n")
        }
    }
}

/// Texto que recibe engram: el resumen de la conversacion (objetivo, decisiones, archivos y
/// pendientes) mas el estado que no cabe en el y la ruta del historial completo de la sesion.
fn engram_note(sid: &str, summary: &str) -> String {
    format!(
        "{}\n\n## Real CLI (guardado antes de la autocompactacion)\n{}",
        summary.trim(),
        engram_state(sid)
    )
}

/// Datos del entorno que acompanan a cualquier memoria de Real CLI.
fn engram_state(sid: &str) -> String {
    let cwd = env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let log = session_dir(sid)
        .map(|d| d.join("messages.jsonl").display().to_string())
        .unwrap_or_else(|| "(no encontrado)".to_string());
    let mode = if ORCH.load(Ordering::SeqCst) {
        "orquestador"
    } else if PLAN.load(Ordering::SeqCst) {
        "plan"
    } else {
        "build"
    };
    let mut out = format!("- Espacio de trabajo: {cwd}\n");
    out.push_str(&format!(
        "- Modelo: {} \u{00b7} pensamiento: {} \u{00b7} modo: {}\n",
        model_label(),
        effort_label(),
        mode
    ));
    out.push_str(&format!("- Sesion de Kiro: {sid}\n"));
    out.push_str(&format!("- Historial completo: {log}\n"));
    out.push_str(&format!(
        "- Contexto: ~{} de {} tokens (limite de autocompact {})\n",
        fmt_tokens(ctx_used()),
        fmt_tokens(ctx_window()),
        fmt_tokens(autocompact_limit())
    ));
    let tasks = tasklist::view(&my_key());
    if !tasks.is_empty() {
        out.push_str("\n### Tareas\n");
        for t in tasks {
            out.push_str(&format!("- [{}] {}\n", t.status, t.content));
        }
    }
    out
}

/// Margen con el que se anticipa la compactacion: el contexto llegara al limite cuando lo que
/// queda sea menor que lo que crecio el ultimo turno, y como minimo un 10% del limite. Asi el
/// aviso y el guardado en engram salen antes de tocar el limite, no cuando ya se paso.
fn limit_soon() -> bool {
    reaches_limit_soon(
        ctx_used(),
        autocompact_limit(),
        TURN_GROWTH.load(Ordering::SeqCst),
    )
}

/// Decicion pura de `limit_soon`: el contexto llegara al limite cuando lo que queda sea menor que
/// lo que crecio el ultimo turno, y como minimo un 10% del limite (o 2k tokens en ventanas
/// pequenas).
fn reaches_limit_soon(used: usize, limit: usize, growth: usize) -> bool {
    if limit == 0 {
        return false;
    }
    let margin = growth.max(limit / 10).max(2_000);
    limit.saturating_sub(used) <= margin
}

fn checkpoint_title() -> String {
    let name = env::current_dir()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| "workspace".to_string());
    format!("Real CLI: checkpoint antes de compactar ({name})")
}

/// Checkpoint sin llamar al modelo: estado del entorno y el final legible del historial. Se guarda
/// cuando se sabe que el contexto va a llegar al limite, antes de que la compactacion cambie de
/// sesion, para que nada de lo hablado se pierda aunque la compactacion falle.
fn checkpoint_note(sid: &str, remaining: usize, growth: usize) -> String {
    let mut out = String::from(
        "## Goal\nCheckpoint automatico de Real CLI: el contexto va a llegar al limite y la conversacion \
         se compactara en una sesion nueva. Se guarda el estado y el final del historial para no perder nada.\n\n",
    );
    out.push_str(&format!(
        "- Faltan ~{} tokens para el limite; el ultimo turno crecio ~{}.\n\n",
        fmt_tokens(remaining),
        fmt_tokens(growth)
    ));
    out.push_str(&engram_state(sid));
    if let Some(log) = session_tail(sid, 512 * 1024) {
        let history = readable_history(&log, 30_000);
        if !history.trim().is_empty() {
            out.push_str("\n## Historial de la sesion (principio y final)\n");
            out.push_str(history.trim());
            out.push('\n');
        }
    }
    out
}

/// Aviso desde el vigilante (otro hilo) sin romper la linea que se esta escribiendo.
fn watcher_say(text: &str) {
    if hud::on() {
        say!("{text}");
        return;
    }
    let _g = IO_LOCK.lock();
    print!("\r\x1b[2K  {DIM}{text}{RST}\r\n");
    io::stdout().flush().ok();
}

/// Si se sabe que el contexto va a llegar al limite, guarda el estado en engram antes de compactar.
/// Una vez por ciclo: al cambiar de sesion (new_session) se vuelve a habilitar.
fn pre_save_if_soon(sid: &str) {
    if !limit_soon() || PRE_SAVED.swap(true, Ordering::SeqCst) {
        return;
    }
    let limit = autocompact_limit();
    let used = ctx_used();
    let remaining = limit.saturating_sub(used);
    let growth = TURN_GROWTH.load(Ordering::SeqCst);
    watcher_say(&format!(
        "el contexto va a llegar al limite (~{} de {}, faltan {}); guardo el estado en engram antes de compactar",
        fmt_tokens(used),
        fmt_tokens(limit),
        fmt_tokens(remaining)
    ));
    match engram::save_observation(
        &checkpoint_title(),
        &checkpoint_note(sid, remaining, growth),
        "manual",
    ) {
        Ok(_) => watcher_say("estado guardado en engram (checkpoint antes de compactar)"),
        Err(why) => watcher_say(&format!("no pude guardar el checkpoint en engram: {why}")),
    }
}

/// Caracteres de historial que caben en la peticion de resumen: la mitad de la ventana, a unos 3
/// caracteres por token (el codigo rinde menos que la prosa), entre 60k y 1,2M.
fn summary_budget(window: usize) -> usize {
    (window / 2 * 3).clamp(60_000, 1_200_000)
}

fn clip_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut o: String = s.chars().take(n).collect();
    o.push_str(" [...]");
    o
}

/// Historial legible de messages.jsonl, al estilo de pi: [User], [Assistant], [Tool call] y
/// [Tool result], estos dos recortados. Devuelve la primera peticion del usuario y el final del
/// historial que cabe en budget caracteres.
fn transcript(log: &str, budget: usize) -> (String, String) {
    let items = history_items(log);
    let head = items
        .iter()
        .find(|i| i.starts_with("[User]"))
        .cloned()
        .unwrap_or_default();
    let mut tail: Vec<&str> = Vec::new();
    let mut size = head.len();
    for it in items.iter().rev() {
        if size + it.len() + 1 > budget {
            break;
        }
        size += it.len() + 1;
        tail.push(it);
    }
    tail.reverse();
    if tail.first().is_some_and(|f| *f == head) {
        tail.remove(0);
    }
    (head, tail.join("\n"))
}

/// Historial completo pero legible: se queda con lo que cuenta la sesion (peticiones, respuestas y
/// llamadas a herramientas) y recorta las salidas de herramientas. Si no cabe en `budget` se guarda
/// el principio (el objetivo) y el final (el estado actual), que es lo que hace falta para seguir.
fn readable_history(log: &str, budget: usize) -> String {
    let items = history_items(log);
    let head_budget = budget * 2 / 5;
    let mut head: Vec<&str> = Vec::new();
    let mut size = 0usize;
    for it in &items {
        if size + it.len() + 1 > head_budget {
            break;
        }
        size += it.len() + 1;
        head.push(it);
    }
    let mut tail: Vec<&str> = Vec::new();
    if head.len() < items.len() {
        let mut used = size;
        for it in items[head.len()..].iter().rev() {
            if used + it.len() + 1 > budget {
                break;
            }
            used += it.len() + 1;
            tail.push(it);
        }
        tail.reverse();
    }
    let mut out = head.join("\n");
    if !tail.is_empty() {
        out.push_str("\n[...]\n");
        out.push_str(&tail.join("\n"));
    }
    out
}

/// Parte el texto en trozos de como mucho `max` bytes sin cortar caracteres: engram trunca las
/// observaciones a 50 KB, asi que el historial se guarda en varias partes completas.
fn chunks_by_bytes(text: &str, max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        let mut line = line.to_string();
        while line.len() > max {
            let cut = floor_char_boundary(&line, max);
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(line[..cut].to_string());
            line = line[cut..].to_string();
        }
        if !cur.is_empty() && cur.len() + line.len() + 1 > max {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(&line);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn floor_char_boundary(s: &str, max: usize) -> usize {
    let mut i = max.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    if i == 0 {
        // El primer caracter no cabe entero: se parte despues de el para no cortar UTF-8.
        s.chars().next().map(char::len_utf8).unwrap_or(s.len())
    } else {
        i
    }
}

/// Convierte cada linea de messages.jsonl en un texto legible y recortado.
fn history_items(log: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let p = &v["payload"];
        let item = match p["type"].as_str() {
            Some("user") => {
                let raw = p["content"].as_str().unwrap_or("");
                let body = if raw.starts_with("You are jarvis-code") {
                    raw.rsplit_once("\n\n\n").map_or(raw, |(_, b)| b)
                } else {
                    raw
                };
                let body = body.split("\n\n[").next().unwrap_or(body).trim();
                if body.is_empty()
                    || body.starts_with(SUMMARY_ASK)
                    || body.starts_with("[Autonomous check]")
                {
                    continue;
                }
                format!("[User]: {}", clip_chars(body, 6000))
            }
            Some("assistant") if p["operationType"].as_str() == Some("Say") => {
                let t = p["content"].as_str().unwrap_or("").trim();
                if t.is_empty() {
                    continue;
                }
                format!("[Assistant]: {}", clip_chars(t, 4000))
            }
            Some("tool_call") => {
                let name = p["toolName"].as_str().unwrap_or("tool");
                if name == "load_resource" {
                    continue;
                }
                format!(
                    "[Tool call] {name} {}",
                    clip_chars(&p["args"].to_string(), 400)
                )
            }
            Some("tool_result") => format!(
                "[Tool result]: {}",
                clip_chars(p["content"].as_str().unwrap_or("").trim(), 500)
            ),
            _ => continue,
        };
        items.push(item);
    }
    items
}

/// Error que dice que la conversacion ya no cabe en la ventana del modelo. Los textos son los que
/// reconoce pi (packages/ai/src/utils/overflow.ts) para los proveedores habituales.
fn is_overflow(msg: &str) -> bool {
    let m = msg.to_lowercase();
    [
        "prompt is too long",
        "prompt too long",
        "input is too long",
        "too long for requested model",
        "exceeds the context window",
        "context window exceeded",
        "context window exceeds",
        "maximum context length",
        "context_length_exceeded",
        "context length exceeded",
        "contextwindowexceeded",
        "contextwindowoverflow",
        "request_too_large",
        "too many tokens",
        "token limit exceeded",
        "exceeded model token limit",
        "context limit",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Ultimo displayError que Kiro escribio en la sesion despues del byte from.
fn turn_error(id: &str, from: u64) -> Option<String> {
    let len = session_len(id);
    if len <= from {
        return None;
    }
    let tail = session_tail(id, len - from)?;
    tail.lines()
        .rev()
        .filter(|l| l.contains("\"key\":\"displayError\""))
        .find_map(|l| {
            serde_json::from_str::<Value>(l).ok()?["payload"]["value"]["message"]
                .as_str()
                .map(String::from)
        })
}

static LOADING: AtomicBool = AtomicBool::new(false);

fn ago(t: std::time::SystemTime) -> String {
    let s = std::time::SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if s < 3600 {
        format!("hace {} min", (s / 60).max(1))
    } else if s < 86400 {
        format!("hace {} h", s / 3600)
    } else {
        format!("hace {} d", s / 86400)
    }
}

// Sesiones anteriores de jarvis en esta carpeta, las mas recientes primero: (id, hace cuanto, primer mensaje).
// Kiro las guarda en ~/.kiro/sessions/<hash>/sess_<id>/ (session.json y messages.jsonl). Las de jarvis se reconocen
// porque su primer mensaje lleva el preambulo, y solo cuentan las que ya recibieron una respuesta.
fn saved_sessions(current: &str) -> Vec<(String, String, String)> {
    let root = ext::kiro_root().join("sessions");
    let norm = |s: &str| s.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let here = norm(
        &env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    );
    let Ok(hashes) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut found: Vec<(std::time::SystemTime, String, String)> = Vec::new();
    for h in hashes.flatten() {
        let Ok(subs) = fs::read_dir(h.path()) else {
            continue;
        };
        for s in subs.flatten() {
            let id = s.file_name().to_string_lossy().to_string();
            if !id.starts_with("sess_")
                || id == current
                || id.trim_start_matches("sess_") == current
            {
                continue;
            }
            let meta: Value = fs::read_to_string(s.path().join("session.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(Value::Null);
            let same = meta["workspacePaths"].as_array().map_or(false, |a| {
                a.iter()
                    .any(|p| p.as_str().map_or(false, |p| norm(p) == here))
            });
            if !same {
                continue;
            }
            let msgs = s.path().join("messages.jsonl");
            let Ok(f) = fs::File::open(&msgs) else {
                continue;
            };
            let mut title = String::new();
            let mut have_user = false;
            let mut replied = false;
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if !have_user && line.contains("\"type\":\"user\"") {
                    have_user = true;
                    let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    let t = v["payload"]["content"].as_str().unwrap_or("");
                    if !t.starts_with("You are jarvis-code") {
                        break;
                    }
                    // El mensaje es preambulo + "\n\n\n" + texto del usuario + "\n\n[" + avisos de los hooks.
                    let body = t.rsplit_once("\n\n\n").map_or(t, |(_, b)| b);
                    let body = body.split("\n\n[").next().unwrap_or(body);
                    title = body
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(70)
                        .collect();
                } else if have_user && line.contains("\"type\":\"assistant\"") {
                    replied = true;
                    break;
                }
            }
            if !replied {
                continue;
            }
            if title.is_empty() {
                title = "(sin t\u{ed}tulo)".to_string();
            }
            let when = fs::metadata(&msgs)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            found.push((when, id, title));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found
        .into_iter()
        .take(12)
        .map(|(w, id, t)| (id, ago(w), t))
        .collect()
}

/// Sesiones de esta carpeta que guarda el agente ACP (session/list), para los motores que no son Kiro.
fn agent_sessions(acp: &mut Acp, current: &str) -> Result<Vec<(String, String, String)>, String> {
    let cwd = env::current_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let r = acp.request("session/list", json!({ "cwd": cwd }))?;
    let mut sessions = r["sessions"].as_array().cloned().unwrap_or_default();
    sessions.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
    Ok(sessions
        .iter()
        .filter_map(|s| {
            let id = s["sessionId"].as_str().filter(|id| *id != current)?;
            let when: String = s["updatedAt"]
                .as_str()
                .unwrap_or("")
                .replace('T', " ")
                .chars()
                .take(16)
                .collect();
            let title: String = s["title"]
                .as_str()
                .unwrap_or("(sin t\u{ed}tulo)")
                .chars()
                .take(70)
                .collect();
            Some((id.to_string(), when, title))
        })
        .take(12)
        .collect())
}

// Muestra el historial de una sesion retomada leyendo su messages.jsonl: mensajes, herramientas y respuestas.
fn show_history(acp: &mut Acp, id: &str) {
    let root = ext::kiro_root().join("sessions");
    let Ok(hashes) = fs::read_dir(&root) else {
        return;
    };
    let Some(file) = hashes
        .flatten()
        .map(|h| h.path().join(id).join("messages.jsonl"))
        .find(|p| p.is_file())
    else {
        return;
    };
    let Ok(f) = fs::File::open(&file) else { return };
    let mut internal: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let p = &v["payload"];
        match p["type"].as_str() {
            Some("user") => {
                let raw = p["content"].as_str().unwrap_or("");
                ext::add_chars(raw.len());
                let body = if raw.starts_with("You are jarvis-code") {
                    raw.rsplit_once("\n\n\n").map_or(raw, |(_, b)| b)
                } else {
                    raw
                };
                let text = body
                    .split("\n\n[")
                    .next()
                    .unwrap_or(body)
                    .trim()
                    .replace('\n', "\n    ");
                if !text.is_empty() {
                    acp.emit_line(&format!("\n  {GOLD}\u{258e}{RST} {WHITE}{text}{RST}"));
                }
            }
            Some("assistant") if p["operationType"].as_str() == Some("Say") => {
                let t = p["content"].as_str().unwrap_or("");
                if !t.trim().is_empty() {
                    acp.emit_text(t);
                    acp.emit_line("");
                }
            }
            Some("tool_call") => {
                let cid = p["toolCallId"].as_str().unwrap_or("").to_string();
                if p["toolName"].as_str() == Some("load_resource") {
                    internal.push(cid);
                    continue;
                }
                if seen.contains(&cid) {
                    continue;
                }
                seen.push(cid);
                let title = p["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or(p["toolName"].as_str())
                    .unwrap_or("herramienta");
                let args = p["args"].to_string();
                ext::add_chars(args.len());
                acp.emit_line(&format!("  {AMBER}\u{25b8}{RST} {DIM}{title}{RST}"));
                if args != "null" && args != "{}" {
                    acp.emit_line(&format!(
                        "    {DIM}{}{RST}",
                        args.chars().take(110).collect::<String>()
                    ));
                }
            }
            Some("tool_result") => {
                let cid = p["toolCallId"].as_str().unwrap_or("");
                let c = p["content"].as_str().unwrap_or("");
                ext::add_chars(c.len());
                if internal.iter().any(|x| x == cid) {
                    continue;
                }
                if let Some(first) = c.lines().map(|l| l.trim()).find(|l| !l.is_empty()) {
                    acp.emit_line(&format!(
                        "    {DIM}\u{2502} {}{RST}",
                        first.chars().take(110).collect::<String>()
                    ));
                }
            }
            _ => {}
        }
    }
}

// Retoma una sesion guardada de Kiro (session/load). El historial que reenvia Kiro no se imprime.
// Vuelve a poner el modelo y el pensamiento con que se guardo la sesion: Kiro no los restaura al
// cargarla y el cambio de modo (jarvis-only) la deja en auto.
fn load_session(acp: &mut Acp, id: &str) -> Result<(), String> {
    // El modelo elegido se guarda antes de cargar: Kiro deja la sesion en auto al cambiar de modo.
    let wanted = acp.pinned_model();
    ext::reset_tokens();
    set_real_ctx(None);
    // La sesion retomada puede estar ya cerca del limite: se vuelve a poder anticipar.
    PRE_SAVED.store(false, Ordering::SeqCst);
    TURN_GROWTH.store(0, Ordering::SeqCst);
    let (saved_model, saved_effort) = saved_model(id);
    let cwd = env::current_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    LOADING.store(ext::kiro(), Ordering::SeqCst);
    let res = acp.request(
        "session/load",
        json!({ "sessionId": id, "cwd": cwd, "mcpServers": ext::servers(&cwd) }),
    );
    LOADING.store(false, Ordering::SeqCst);
    let res = res?;
    if let Some(a) = ext::agent_mode() {
        let _ = acp.request(
            "session/set_config_option",
            json!({ "sessionId": id, "configId": "mode", "value": a }),
        );
        thread::sleep(Duration::from_millis(2000));
    }
    if res["configOptions"].is_array() {
        acp.read_models(&res["configOptions"]);
        acp.read_efforts(&res["configOptions"]);
    }
    if let Some(ms) = res["models"]["availableModels"].as_array() {
        acp.models = ms
            .iter()
            .filter_map(|x| x["modelId"].as_str().map(String::from))
            .collect();
        if let Some(cur) = res["models"]["currentModelId"].as_str() {
            acp.model = cur.to_string();
        }
    }
    if let Some(c) = saved_model.or(wanted) {
        let kept = acp.keep_model(id, &c);
        acp.model = kept;
    }
    if let Some(e) = saved_effort {
        if acp.efforts.contains(&e) {
            let _ = acp.set_effort(id, &e);
        }
    }
    ext::mark_session();
    set_label(&acp.model.clone());
    PREAMBLE.store(false, Ordering::SeqCst);
    refresh_usage(id);
    Ok(())
}

/// Carpeta de una sesion de Kiro: <kiro_root>/sessions/<hash del espacio>/sess_<id>.
fn session_dir(id: &str) -> Option<PathBuf> {
    let name = if id.starts_with("sess_") {
        id.to_string()
    } else {
        format!("sess_{id}")
    };
    let root = ext::kiro_root().join("sessions");
    fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|h| h.path().join(&name))
        .find(|p| p.is_dir())
}

/// Modelo y nivel de pensamiento que Kiro guardo en session.json.
fn saved_model(id: &str) -> (Option<String>, Option<String>) {
    let Some(dir) = session_dir(id) else {
        return (None, None);
    };
    let meta: Value = fs::read_to_string(dir.join("session.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let get = |k: &str| meta[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    (get("modelId"), get("effortLevel"))
}

/// Ultimos bytes de messages.jsonl (como mucho max), empezando en una linea completa.
fn session_tail(id: &str, max: u64) -> Option<String> {
    let path = session_dir(id)?.join("messages.jsonl");
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).to_string();
    Some(if start > 0 {
        text.split_once('\n')
            .map_or(String::new(), |(_, r)| r.to_string())
    } else {
        text
    })
}

fn session_len(id: &str) -> u64 {
    session_dir(id)
        .and_then(|d| fs::metadata(d.join("messages.jsonl")).ok())
        .map_or(0, |m| m.len())
}

// Tokens de contexto que mide el propio Kiro (contextUsage en messages.jsonl). Kiro da un porcentaje
// de la ventana del modelo con que se midio; se guarda en tokens para que siga valiendo al cambiar de
// modelo (de 1M a 200k el mismo contexto pasa del 20% al 100%). None: aun no hay medida y se estima.
// Junto a la medida va la estimacion de ese momento: lo que entra despues se suma estimado.
static REAL_CTX: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// Ventana de contexto real que el agente manda por ACP (`usage_update`, campo `size`). 0: el
/// motor no la ha mandado y se usa la estimacion por familia de `window_for`.
static REAL_WIN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Tokens que crecio el contexto en el ultimo turno. Sirve para saber, antes de compactar, si el
/// turno que viene va a llegar al limite.
static TURN_GROWTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Ya se guardo el checkpoint de este ciclo (entre compactacion y compactacion).
static PRE_SAVED: AtomicBool = AtomicBool::new(false);

fn set_real_ctx(v: Option<usize>) {
    if let Ok(mut g) = REAL_CTX.lock() {
        *g = v.map(|t| (t, ext::est_tokens()));
    }
}

/// Numero de tokens en JSON, admitiendo entero o decimal (algunos agentes mandan `53000.0`).
fn as_tok(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f as u64)
    })
}

/// ACP `usage_update`: el agente reporta cuantos tokens lleva en contexto (`used`) y la ventana
/// real del modelo (`size`). Cualquier motor que hable ACP moderno lo manda, asi que el contexto
/// se detecta solo en vez de estimarse por familia. Un `size` de 0 o ausente no toca nada.
fn note_usage(u: &Value) {
    if let Some(size) = as_tok(&u["size"]) {
        if size > 0 {
            REAL_WIN.store(size.min(usize::MAX as u64) as usize, Ordering::SeqCst);
        }
    }
    if let Some(used) = as_tok(&u["used"]) {
        set_real_ctx(Some(used.min(usize::MAX as u64) as usize));
    }
}

/// Ultimo porcentaje de contexto que Kiro anoto en el historial (`contextUsage` de messages.jsonl).
/// Se lee tambien mientras Kiro escribe, asi que una ultima linea a medias se ignora.
fn last_context_pct(tail: &str) -> Option<f64> {
    tail.lines()
        .rev()
        .filter(|l| l.contains("\"key\":\"contextUsage\""))
        .find_map(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| v["payload"]["value"]["usagePercentage"].as_f64())
        })
}

fn refresh_usage(id: &str) {
    // Si el agente manda su propio uso por ACP (usage_update), ese `used` es la medida buena:
    // no se machaca con el porcentaje de Kiro, que depende de la ventana estimada.
    if REAL_WIN.load(Ordering::SeqCst) > 0 {
        return;
    }
    // Si la sesion lleva muchas herramientas con salidas grandes, la ultima linea contextUsage
    // puede quedar antes de los ultimos 512 KiB: se amplia hasta 8 MiB antes de rendirse.
    let mut window = 512 * 1024u64;
    let pct = loop {
        let Some(tail) = session_tail(id, window) else {
            return;
        };
        if let Some(pct) = last_context_pct(&tail) {
            break pct;
        }
        if window >= session_len(id).max(window) || window >= 8 * 1024 * 1024 {
            return;
        }
        window *= 4;
    };
    set_real_ctx(Some((pct.max(0.0) / 100.0 * ctx_window() as f64) as usize));
}

/// Tokens de contexto: los que mide Kiro si ya los hay, si no la estimacion por caracteres.
///
/// La estimacion por caracteres (bytes de cada herramienta / 4) no sabe que Kiro resume o no
/// repite contenido ya visto: tras muchas llamadas con salidas grandes se dispara muy por
/// encima de lo real. Por eso lo que crece sobre la ultima medida real se recorta a una cuarta
/// parte de la ventana del modelo: basta para que el limite siga saltando si el contexto de
/// verdad crece deprisa entre dos medidas, sin que un turno con mucha salida de herramientas
/// muestre un porcentaje que no tiene relacion con lo que el modelo recibe.
fn ctx_used() -> usize {
    let est = ext::est_tokens();
    match REAL_CTX.lock().ok().and_then(|g| *g) {
        Some((real, at)) => {
            let grown = est.saturating_sub(at).min(ctx_window() / 4);
            real + grown
        }
        None => est,
    }
}

fn clear_screen() {
    if hud::on() {
        hud::clear();
        return;
    }
    let mut out = io::stdout();
    let _ = execute!(out, Clear(ClearType::All), MoveTo(0, 0));
}

fn print_help() {
    say!();
    for (c, d) in COMMANDS.iter().chain(ext::EXT_COMMANDS.iter()) {
        say!("  {GOLD}{c:<14}{RST} {DIM}{d}{RST}");
    }
    say!("  {DIM}alt+enter nueva línea · flechas historial · tab completa · f1 ayuda · f2 modelo · f3 pensar · f4 panel · re pág/av pág desplazan{RST}\n");
}

/// Estado que pintan la cabecera y los paneles de la pantalla completa.
fn hud_status() -> hud::Status {
    let mode = if ORCH.load(Ordering::SeqCst) {
        "ORQUESTADOR"
    } else if PLAN.load(Ordering::SeqCst) {
        "PLAN"
    } else {
        "BUILD"
    };
    let eff = effort_label();
    let win = ctx_window();
    let limit = autocompact_limit();
    hud::Status {
        model: model_display(&model_label()),
        effort: if eff.is_empty() {
            String::new()
        } else {
            effort_name(&eff)
        },
        mode,
        auto: AUTO.load(Ordering::SeqCst),
        review: REVIEW.load(Ordering::SeqCst),
        yolo: YOLO.load(Ordering::SeqCst),
        agent: ext::active_agent(),
        ctx_used: ctx_used(),
        ctx_win: win,
        auto_pct: if limit == 0 {
            0
        } else {
            (limit * 100 / win.max(1)).min(100)
        },
        team: team::summary(&my_key()),
        todos: tasklist::view(&my_key())
            .into_iter()
            .map(|item| (item.content, item.status))
            .collect(),
    }
}

fn main() -> ExitCode {
    if let Some(code) = team::cli_entry() {
        return code;
    }
    if let Some(code) = subagent::cli_entry() {
        return code;
    }
    if let Some(code) = mcp::cli_entry() {
        return code;
    }
    if let Some(code) = share::cli_entry() {
        return code;
    }
    if let Some(code) = limpiar::cli_entry() {
        return code;
    }
    // Este Real es una sesion propia aunque se haya abierto desde el bash de otro Real.
    subagent::set_session_key(&my_key());
    let mut auto_yes = false;
    // Con JARVIS_DEBUG el stderr de kiro-cli sale a la consola y pisaria la pantalla completa.
    let mut classic =
        env::var_os("REAL_CLASSIC").is_some() || env::var_os("JARVIS_DEBUG").is_some();
    let mut parts: Vec<String> = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-y" | "--yes" | "--yolo" => auto_yes = true,
            "--plan" => PLAN.store(true, Ordering::SeqCst),
            "--classic" | "--clasico" => classic = true,
            "--motor" | "--backend" => {
                let key = args.next().unwrap_or_default();
                match ext::check_backend(&key) {
                    Ok(k) => ext::use_backend(k),
                    Err(e) => {
                        say_err!("{RED}error:{RST} {e}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            "--motores" | "--backends" => {
                for l in ext::backend_lines() {
                    say!("  {l}");
                }
                return ExitCode::SUCCESS;
            }
            "-h" | "--help" => {
                say!("{HELP}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" | "version" => {
                say!("real {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            _ => parts.push(a),
        }
    }
    // fija el motor de esta ejecucion: otro proceso de real puede cambiar ~/.jarvis/backend mientras esta corre
    ext::use_backend(&ext::backend());
    status::set("idle", "esperando");
    if parts.first().map(String::as_str) == Some("login") && parts.len() <= 2 {
        let key = parts.get(1).cloned().unwrap_or_else(ext::backend);
        return match login(&key).and_then(|()| ext::save_backend(&ext::backend())) {
            Ok(()) => {
                say!(
                    "{GREEN}✓{RST} sesión iniciada en {}; real usará este motor al abrirse",
                    ext::backend_name()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                say_err!("{RED}error al iniciar sesión:{RST} {e}");
                ExitCode::FAILURE
            }
        };
    }
    // Activa el soporte ANSI en la consola de Windows.
    let _ = execute!(io::stdout(), ResetColor);

    if parts.is_empty() {
        let full = !classic
            && hud::start(hud::Hooks {
                status: hud_status,
                suggest: suggestions,
                cycle_agent: ext::cycle_agent,
            });
        if full {
            hud::system(&format!(
                "conectando con {} ACP\u{2026}",
                ext::backend_name()
            ));
        } else {
            if io::stdout().is_terminal() {
                print!("\x1b[2J\x1b[3J\x1b[H");
            }
            banner();
            print!("  {DIM}conectando con {}...{RST}", ext::backend_name());
            io::stdout().flush().ok();
        }
    }
    YOLO.store(auto_yes, Ordering::SeqCst);
    // El servidor MCP de Kiro lee esta marca al conectar: tiene que existir antes de la sesion.
    sync_codemode();
    sync_desktop();
    codemode::prune(Duration::from_secs(48 * 3600));
    let (mut acp, mut sid) = match start(auto_yes) {
        Ok(v) => v,
        Err(e) => {
            hud::stop();
            say_err!(
                "{RED}error al iniciar {} por ACP:{RST} {e}",
                ext::backend_name()
            );
            say_err!("Si falta la sesión, ejecuta: real login {}", ext::backend());
            return ExitCode::FAILURE;
        }
    };
    // Antes de cualquier turno: tambien en el modo de una sola tarea, que antes se quedaba con el 80% por defecto.
    load_autocompact();

    if !parts.is_empty() {
        start_sub_tail();
        let res = prompt(&mut acp, &mut sid, &parts.join(" "));
        // Una sola tarea: antes de salir se espera a los subagentes de segundo plano que lanzo y
        // se le entregan sus resultados, igual que en modo interactivo.
        if res.is_ok() {
            finish_background(&mut acp, &mut sid);
        }
        subagent::shutdown_all();
        let _ = subagent::clear();
        team::shutdown(&my_key());
        tasklist::remove(&my_key());
        return match res {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                say_err!("{RED}error:{RST} {e}");
                ExitCode::FAILURE
            }
        };
    }

    if !hud::on() {
        print!("\r\x1b[2K");
    }
    hud::connected();
    let model = model_label();
    hud::system(&format!(
        "enlace establecido \u{00b7} modelo {} \u{00b7} escribe una tarea o / para comandos, F1 ayuda",
        if model.is_empty() { "por defecto" } else { model.as_str() }
    ));
    team::cleanup_orphans();
    // Los agentes de sesiones cerradas de golpe no deben aparecer como activos ni llenar el panel.
    subagent::sweep_stale();
    let _ = subagent::clear();
    tasklist::remove(&my_key());
    // Una marca de cancelacion que dejo un cierre brusco no debe matar el trabajo de esta sesion.
    mcp::set_cancel(&my_key(), false);
    start_sub_tail();
    start_sub_watch();
    ext::start_config_watch();
    if let Some(name) = profiles::startup() {
        match profiles::get(&name) {
            Some(chosen) => apply_profile(&mut acp, &sid, &chosen),
            None => say!("  {DIM}el perfil de inicio \"{name}\" ya no existe{RST}\n"),
        }
    }
    let mut history: Vec<String> = Vec::new();
    while let Some(input) = read_input(&mut history) {
        if input == hud::WAKE {
            // Nadie escribio: un subagente de segundo plano termino o dejo un mensaje para el lider.
            deliver_bg(&mut acp, &mut sid);
            continue;
        }
        // Lo que el usuario le pide al orquestador mientras el equipo trabaja se reenvia ya a los
        // subagentes vivos: no esperan al siguiente turno para enterarse de un cambio de rumbo.
        if !input.starts_with('/') && subagent::any_running() {
            let n = subagent::broadcast_user(&input);
            if n > 0 {
                hud::system(&format!(
                    "\u{25b8} instruccion nueva reenviada a {n} subagente(s) activo(s)"
                ));
            }
        }
        hud::echo(&input);
        match input.as_str() {
            "/exit" | "/salir" => {
                status::set("idle", "saliendo");
                break;
            }
            "/clear" => {
                clear_screen();
                banner();
                continue;
            }
            s if s == "/rewind" || s.starts_with("/rewind ") || s == "/deshacer" => {
                let arg = s
                    .strip_prefix("/rewind")
                    .map(str::trim)
                    .unwrap_or("")
                    .to_lowercase();
                if arg == "lista" || arg == "list" {
                    let marks = snapshot::boundaries();
                    if marks.is_empty() {
                        say!("  {DIM}no hay checkpoints todavia{RST}\n");
                    } else {
                        for m in marks {
                            say!("  {GOLD}\u{25cf}{RST} {DIM}{m}{RST}");
                        }
                    }
                    continue;
                }
                let turns = if arg.is_empty() {
                    1
                } else {
                    match arg.parse::<usize>() {
                        Ok(n) if (1..=20).contains(&n) => n,
                        _ => {
                            say!("  {RED}\u{2717}{RST} {DIM}uso: /rewind [n] (1-20) o /rewind lista{RST}\n");
                            continue;
                        }
                    }
                };
                match snapshot::rewind(turns) {
                    Ok(msg) => say!("  {GREEN}\u{2713}{RST} {DIM}{msg}{RST}\n"),
                    Err(e) => say!("  {RED}\u{2717}{RST} {DIM}{e}{RST}\n"),
                }
                continue;
            }
            "/help" => {
                print_help();
                continue;
            }
            s if prof_args(s).is_some() => {
                let arg = prof_args(s).unwrap_or_default();
                let (verb, rest) = match arg.split_once(' ') {
                    Some((a, b)) => (a.to_lowercase(), b.trim().to_string()),
                    None => (arg.to_lowercase(), String::new()),
                };
                match verb.as_str() {
                    "" | "ver" | "lista" | "list" => {
                        let list = profiles::load();
                        if list.is_empty() {
                            say!("  {DIM}no hay perfiles. Crea uno con {RST}{GOLD}/real:profiles guardar <nombre>{RST}{DIM}: guarda el modelo, pensamiento y modos actuales{RST}\n");
                            continue;
                        }
                        let start = profiles::startup();
                        let names: Vec<String> = list.iter().map(|x| {
                            let mark = if start.as_deref() == Some(x.name.as_str()) { " (inicio)" } else { "" };
                            format!("{}{mark}  \u{2502} {}", x.name, profiles::line(x))
                        }).collect();
                        if verb.is_empty() {
                            if let Some(i) = pick("Aplicar perfil", &names, 0) {
                                let chosen = list[i].clone();
                                apply_profile(&mut acp, &sid, &chosen);
                            }
                        } else {
                            for n in &names {
                                say!("  {GOLD}\u{25cf}{RST} {WHITE}{n}{RST}");
                            }
                            say!("  {DIM}usar <nombre> \u{b7} guardar <nombre> [nota] \u{b7} borrar <nombre> \u{b7} inicio <nombre>|off \u{b7} {}{RST}\n", profiles::path().display());
                        }
                    }
                    "guardar" | "nuevo" | "save" | "new" => {
                        let (name, note) = match rest.split_once(' ') {
                            Some((a, b)) => (a.to_string(), b.trim().to_string()),
                            None => (rest.clone(), String::new()),
                        };
                        if let Err(e) = profiles::valid_name(&name) {
                            say!("  {RED}\u{2717}{RST} {DIM}{e}{RST}\n");
                            continue;
                        }
                        let existed = profiles::get(&name).is_some();
                        let snap = current_profile(&acp, name.clone(), note);
                        match profiles::put(&snap) {
                            Ok(()) => {
                                let what = if existed { "actualizado" } else { "creado" };
                                say!("  {GREEN}\u{2713}{RST} {DIM}perfil {RST}{GOLD}{BOLD}{name}{RST} {DIM}{what}: {}{RST}\n", profiles::line(&snap));
                            }
                            Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                        }
                    }
                    "usar" | "use" | "aplicar" | "cargar" => match profiles::get(&rest) {
                        Some(chosen) => apply_profile(&mut acp, &sid, &chosen),
                        None => say!("  {RED}\u{2717}{RST} {DIM}no hay un perfil llamado {rest}. Usa /real:profiles ver para listarlos{RST}\n"),
                    },
                    "borrar" | "quitar" | "delete" | "remove" => {
                        if rest.is_empty() {
                            say!("  {RED}\u{2717}{RST} {DIM}uso: /real:profiles borrar <nombre>{RST}\n");
                            continue;
                        }
                        match profiles::remove(&rest) {
                            Ok(true) => say!("  {GREEN}\u{2713}{RST} {DIM}perfil {rest} borrado{RST}\n"),
                            Ok(false) => say!("  {DIM}no hay un perfil llamado {rest}{RST}\n"),
                            Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                        }
                    }
                    "inicio" | "default" | "auto" => {
                        let off = rest.is_empty() || matches!(rest.as_str(), "off" | "no" | "apagar" | "ninguno" | "0");
                        let result = if off {
                            profiles::set_startup(None)
                        } else if profiles::get(&rest).is_none() {
                            say!("  {RED}\u{2717}{RST} {DIM}no hay un perfil llamado {rest}{RST}\n");
                            continue;
                        } else {
                            profiles::set_startup(Some(&rest))
                        };
                        match result {
                            Ok(()) if off => say!("  {GREEN}\u{2713}{RST} {DIM}Real ya no aplicara un perfil al abrirse{RST}\n"),
                            Ok(()) => say!("  {GREEN}\u{2713}{RST} {DIM}Real aplicara el perfil {rest} al abrirse{RST}\n"),
                            Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                        }
                    }
                    other => say!("  {RED}\u{2717}{RST} {DIM}no conozco \"{other}\". Usa ver, usar, guardar, borrar o inicio{RST}\n"),
                }
                continue;
            }
            "/model" | "/modelo" => {
                if acp.models.is_empty() && ext::kiro() {
                    let mode = ext::agent_mode().unwrap_or("vibe");
                    // Volver a poner el modo deja la sesion en auto: se guarda el modelo para devolverlo.
                    let keep = acp.pinned_model();
                    if let Ok(r) = acp.request(
                        "session/set_config_option",
                        json!({ "sessionId": sid, "configId": "mode", "value": mode }),
                    ) {
                        acp.read_models(&r["configOptions"]);
                    }
                    if let Some(c) = keep {
                        let kept = acp.keep_model(&sid, &c);
                        acp.model = kept;
                        set_label(&acp.model.clone());
                    }
                }
                let values = acp.models.clone();
                if values.is_empty() {
                    say!(
                        "  {DIM}{} no devolvió una lista de modelos{RST}\n",
                        ext::backend_name()
                    );
                } else {
                    // nombre amigable si el motor lo manda (opencode: "opencode/Big Pickle")
                    let names: Vec<String> = values.iter().map(|v| model_display(v)).collect();
                    let cur = values.iter().position(|m| *m == acp.model).unwrap_or(0);
                    if let Some(i) = pick("Elegir modelo", &names, cur) {
                        match acp.set_model(&sid, &values[i]) {
                            Ok(_) => say!("  {GREEN}✓{RST} {DIM}modelo: {}{RST}\n", names[i]),
                            Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                        }
                    }
                }
                continue;
            }
            "/think" | "/pensar" | "/pensamiento" => {
                let vals = acp.efforts.clone();
                if vals.is_empty() {
                    say!("  {DIM}este modelo no tiene pensamiento nativo: el agente razona con la herramienta think (rasca privada, no toca nada). Con F2 elige un modelo con niveles de pensamiento{RST}\n");
                } else {
                    let names: Vec<String> = vals.iter().map(|v| effort_name(v)).collect();
                    let cur = vals.iter().position(|v| *v == acp.effort).unwrap_or(0);
                    if let Some(i) = pick("Nivel de pensamiento", &names, cur) {
                        match acp.set_effort(&sid, &vals[i]) {
                            Ok(_) => say!(
                                "  {GREEN}\u{2713}{RST} {DIM}pensamiento: {}{RST}\n",
                                names[i]
                            ),
                            Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                        }
                    }
                }
                continue;
            }
            s if s == "/autocompact" || s.starts_with("/autocompact ") => {
                let arg = s["/autocompact".len()..].trim().to_lowercase();
                let chosen: Option<usize> = if arg.is_empty() {
                    let opts = [0usize, 50, 60, 70, 80, 90];
                    let names: Vec<String> = opts
                        .iter()
                        .map(|p| {
                            if *p == 0 {
                                "apagado".to_string()
                            } else {
                                format!("al {p}% del contexto")
                            }
                        })
                        .collect();
                    let now = AUTO_PCT.load(Ordering::SeqCst);
                    let cur = opts.iter().position(|p| *p == now).unwrap_or(0);
                    pick("Compactar solo", &names, cur).map(|i| opts[i])
                } else if matches!(arg.as_str(), "off" | "no" | "apagar" | "apagado" | "0") {
                    Some(0)
                } else {
                    match arg.trim_end_matches('%').parse::<usize>() {
                        Ok(p) if (30..=95).contains(&p) => Some(p),
                        _ => {
                            say!("  {RED}\u{2717}{RST} {DIM}usa /autocompact con un numero de 30 a 95, o off{RST}\n");
                            continue;
                        }
                    }
                };
                if let Some(p) = chosen {
                    let saved = set_autocompact(p);
                    let what = if p == 0 {
                        "apagado".to_string()
                    } else {
                        format!(
                            "se compacta solo al llegar al {p}% del contexto (unos {} tokens)",
                            fmt_tokens(ctx_window() * p / 100)
                        )
                    };
                    let note = if saved {
                        ""
                    } else {
                        " (no pude guardarlo en disco)"
                    };
                    say!("  {GREEN}\u{2713}{RST} {DIM}autocompact: {what}{note}{RST}\n");
                }
                continue;
            }
            s if s == "/subconf" || s == "/subconfig" || s.starts_with("/subconf ") => {
                // Tabla Agente | Modelo | Effort: elige un subagente y fija su modelo y su pensamiento.
                loop {
                    let cfg = subagent::load_config();
                    let mut names: Vec<String> = vec!["(todos) por defecto".to_string()];
                    for (n, _) in subagent::catalog() {
                        names.push(n.to_string());
                    }
                    for n in ext::agent_names() {
                        let dup = names.iter().any(|x| x.eq_ignore_ascii_case(&n));
                        if !dup {
                            names.push(n);
                        }
                    }
                    let row = |kind: &str| {
                        let ag = &cfg["agents"][kind];
                        let m = ag["model"].as_str().unwrap_or("");
                        let e = ag["effort"].as_str().unwrap_or("");
                        format!(
                            "{kind:<22} {m:<30} {}",
                            if e.is_empty() { "\u{2014}" } else { e }
                        )
                    };
                    let dm = cfg["default"]["model"].as_str().unwrap_or("");
                    let de = cfg["default"]["effort"].as_str().unwrap_or("");
                    let rows: Vec<String> = std::iter::once(format!(
                        "{:<22} {:<30} {}",
                        "(todos) por defecto",
                        if dm.is_empty() { "\u{2014}" } else { dm },
                        if de.is_empty() { "\u{2014}" } else { de }
                    ))
                    .chain(names.iter().skip(1).map(|k| row(k)))
                    .collect();
                    let Some(i) = pick("Subagente \u{00b7} modelo \u{00b7} pensamiento", &rows, 0)
                    else {
                        break;
                    };
                    let kind = names[i].clone();
                    let is_default = i == 0;
                    let cfg2 = subagent::load_config();
                    let cur_slot = |key: &str| -> Option<String> {
                        let v = if is_default {
                            cfg2["default"][key].as_str()
                        } else {
                            cfg2["agents"][kind.as_str()][key].as_str()
                        };
                        v.filter(|s| !s.is_empty()).map(String::from)
                    };
                    // 1) modelo
                    let mut mitems: Vec<String> = vec!["por defecto (el del motor)".to_string()];
                    mitems.extend(acp.models.iter().cloned());
                    let cur_m = cur_slot("model")
                        .and_then(|m| acp.models.iter().position(|x| *x == m))
                        .map(|i| i + 1)
                        .unwrap_or(0);
                    if let Some(mi) = pick(&format!("Modelo de {kind}"), &mitems, cur_m) {
                        let model = if mi == 0 {
                            None
                        } else {
                            Some(mitems[mi].clone())
                        };
                        // 2) pensamiento
                        let mut eitems: Vec<String> =
                            vec!["por defecto (el del motor)".to_string()];
                        let evals: Vec<String> = if acp.efforts.is_empty() {
                            vec!["low".to_string(), "medium".to_string(), "high".to_string()]
                        } else {
                            acp.efforts.clone()
                        };
                        eitems.extend(evals.iter().map(|v| effort_name(v)));
                        let cur_e = cur_slot("effort")
                            .and_then(|e| evals.iter().position(|x| *x == e))
                            .map(|i| i + 1)
                            .unwrap_or(0);
                        if let Some(ei) = pick(&format!("Pensamiento de {kind}"), &eitems, cur_e) {
                            let effort = if ei == 0 {
                                None
                            } else {
                                Some(evals[ei - 1].clone())
                            };
                            let res = if is_default {
                                subagent::set_default_model(model.as_deref())
                                    .and_then(|_| subagent::set_default_effort(effort.as_deref()))
                            } else {
                                subagent::set_agent_model(&kind, model.as_deref()).and_then(|_| {
                                    subagent::set_agent_effort(&kind, effort.as_deref())
                                })
                            };
                            match res {
                                Ok(()) => say!(
                                    "  {GREEN}\u{2713}{RST} {DIM}{kind}: modelo {}, pensamiento {}{RST}\n",
                                    model.as_deref().unwrap_or("por defecto"),
                                    effort.as_deref().unwrap_or("por defecto")
                                ),
                                Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                            }
                        }
                    }
                }
                continue;
            }
            s if s == "/sub" || s.starts_with("/sub ") => {
                let rest = s["/sub".len()..].trim().to_string();
                if rest.is_empty() {
                    say!();
                    for (n, d) in subagent::catalog() {
                        say!("  {GOLD}{n:<9}{RST} {DIM}{d}{RST}");
                    }
                    say!("  {DIM}uso: /sub <agente> <tarea> (va a segundo plano y puedes seguir hablando; tambien agentes propios por nombre) \u{00b7} /sub ver muestra u oculta lo que hacen{RST}\n");
                    continue;
                }
                if rest == "ver" || rest == "ocultar" {
                    let on = !SUB_VIEW.load(Ordering::SeqCst);
                    SUB_VIEW.store(on, Ordering::SeqCst);
                    say!(
                        "  {GREEN}\u{2713}{RST} {DIM}vista en vivo de subagentes: {}{RST}\n",
                        if on { "activada" } else { "oculta" }
                    );
                    continue;
                }
                let (kind, task) = match rest.split_once(' ') {
                    Some((k, t)) if !t.trim().is_empty() => {
                        (k.to_lowercase(), t.trim().to_string())
                    }
                    _ => {
                        say!("  {RED}\u{2717}{RST} {DIM}uso: /sub <agente> <tarea>{RST}\n");
                        continue;
                    }
                };
                say!("  {DIM}subagente {kind} lanzandose en segundo plano...{RST}");
                match subagent::run(&json!({ "agent": kind, "prompt": task, "background": true })) {
                    Ok(t) => {
                        say!();
                        for l in t.lines() {
                            say!("  {l}");
                        }
                        say!("  {DIM}panel AGENTES a la derecha: click para entrar a su chat \u{00b7} esc para volver{RST}\n");
                    }
                    Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                }
                continue;
            }
            s if s == "/msg"
                || s == "/mensaje"
                || s.starts_with("/msg ")
                || s.starts_with("/mensaje ") =>
            {
                let rest = s.split_once(' ').map_or("", |(_, r)| r.trim());
                let (to, text) = match rest.split_once(' ') {
                    Some((t, x)) if !x.trim().is_empty() => (t, x.trim()),
                    _ => {
                        say!("  {RED}\u{2717}{RST} {DIM}uso: /msg <id-del-agente|lider|todos> <texto>{RST}\n");
                        continue;
                    }
                };
                match subagent::send_message(to, "lider", text) {
                    Ok(t) => say!("  {GREEN}\u{2713}{RST} {DIM}{t}{RST}\n"),
                    Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                }
                continue;
            }
            s if s == "/submodelo" || s.starts_with("/submodelo ") => {
                let rest = s["/submodelo".len()..].trim().to_string();
                if matches!(rest.as_str(), "off" | "no" | "apagar" | "ninguno") {
                    let _ = subagent::set_default_model(None);
                    say!("  {GREEN}\u{2713}{RST} {DIM}los subagentes usaran el modelo del motor{RST}\n");
                    continue;
                }
                if !rest.is_empty() {
                    match subagent::set_default_model(Some(&rest)) {
                        Ok(()) => say!("  {GREEN}\u{2713}{RST} {DIM}los subagentes usaran el modelo {rest}{RST}\n"),
                        Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                    }
                    continue;
                }
                if acp.models.is_empty() {
                    say!(
                        "  {DIM}{} no devolvio una lista de modelos. Escribe /submodelo <id-del-modelo> o /submodelo off{RST}\n",
                        ext::backend_name()
                    );
                    continue;
                }
                let mut items: Vec<String> = vec!["por defecto (el del motor)".to_string()];
                items.extend(acp.models.iter().cloned());
                let cur = subagent::default_model();
                let cur_i = cur
                    .as_ref()
                    .and_then(|m| acp.models.iter().position(|x| x == m))
                    .map(|i| i + 1)
                    .unwrap_or(0);
                if let Some(i) = pick("Modelo de los subagentes", &items, cur_i) {
                    if i == 0 {
                        let _ = subagent::set_default_model(None);
                        say!("  {GREEN}\u{2713}{RST} {DIM}los subagentes usaran el modelo del motor{RST}\n");
                    } else {
                        let m = acp.models[i - 1].clone();
                        let _ = subagent::set_default_model(Some(&m));
                        say!("  {GREEN}\u{2713}{RST} {DIM}los subagentes usaran {m}{RST}\n");
                    }
                }
                continue;
            }
            "/autonomo" | "/autonomous" => {
                let on = !AUTO.load(Ordering::SeqCst);
                AUTO.store(on, Ordering::SeqCst);
                PREAMBLE.store(true, Ordering::SeqCst);
                if on {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo autonomo: termina todo lo pedido, busca bugs y huerfanos en lo que toca y no deja pendientes{RST}\n");
                } else {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo autonomo desactivado{RST}\n");
                }
                continue;
            }
            "/revisar" | "/review" => {
                let on = !REVIEW.load(Ordering::SeqCst);
                REVIEW.store(on, Ordering::SeqCst);
                PREAMBLE.store(true, Ordering::SeqCst);
                if on {
                    say!("  {GREEN}\u{2713}{RST} {DIM}revision previa activada: la IA planifica y repasa la respuesta dentro de su thinking antes de entregarla{RST}\n");
                } else {
                    say!("  {GREEN}\u{2713}{RST} {DIM}revision previa desactivada: la respuesta se muestra mientras se escribe{RST}\n");
                }
                continue;
            }
            "/codemode" | "/cm" => {
                let on = !CODEMODE.load(Ordering::SeqCst);
                CODEMODE.store(on, Ordering::SeqCst);
                sync_codemode();
                PREAMBLE.store(true, Ordering::SeqCst);
                let auto = if AUTO.load(Ordering::SeqCst) {
                    " y autonomo"
                } else {
                    ""
                };
                if on {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo solo-codemode activado{auto}: el agente trabaja dentro de scripts de codemode y el resto de herramientas se esconde{RST}\n");
                } else {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo solo-codemode desactivado: vuelven todas las herramientas{RST}\n");
                }
                continue;
            }
            "/escritorio" | "/desktop" => {
                let on = !DESKTOP.load(Ordering::SeqCst);
                DESKTOP.store(on, Ordering::SeqCst);
                sync_desktop();
                PREAMBLE.store(true, Ordering::SeqCst);
                if on {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo uso del ordenador activado: el agente ve y maneja las apps del escritorio con agent-desktop y dibuja el cursor azul donde actua{RST}\n");
                } else {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo uso del ordenador desactivado: sesion de agent-desktop y cursor azul cerrados{RST}\n");
                }
                continue;
            }
            s if s == "/equipo"
                || s == "/team"
                || s.starts_with("/equipo ")
                || s.starts_with("/team ") =>
            {
                let arg = s
                    .split_once(' ')
                    .map_or("", |(_, r)| r.trim())
                    .to_lowercase();
                let key = my_key();
                let on = match arg.as_str() {
                    "" | "ver" | "estado" | "status" => {
                        let state = if team::enabled(&key) {
                            "activado"
                        } else {
                            "apagado"
                        };
                        say!("  {GOLD}{BOLD}modo equipo {state}{RST} {DIM}\u{b7} /equipo on|off \u{b7} m\u{e1}ximo {} compa\u{f1}eros activos (JARVIS_TEAM_MAX){RST}", env::var("JARVIS_TEAM_MAX").unwrap_or_else(|_| "5".to_string()));
                        for l in team::report(&key).lines() {
                            say!("    {DIM}{l}{RST}");
                        }
                        say!();
                        continue;
                    }
                    "on" | "si" | "s\u{ed}" | "activar" | "1" => true,
                    "off" | "no" | "apagar" | "desactivar" | "0" => false,
                    _ => {
                        say!("  {RED}\u{2717}{RST} {DIM}uso: /equipo on, /equipo off o /equipo para ver el equipo{RST}\n");
                        continue;
                    }
                };
                if !team::set_enabled(&key, on) {
                    say_err!(
                        "{RED}error:{RST} no pude guardar la marca {}\n",
                        team::flag_path(&key).display()
                    );
                    continue;
                }
                PREAMBLE.store(true, Ordering::SeqCst);
                if on {
                    let plan = if PLAN.load(Ordering::SeqCst) {
                        " (en modo plan no se usa: es de solo lectura)"
                    } else {
                        ""
                    };
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo equipo activado{plan}: el agente decide cu\u{e1}ndo crear compa\u{f1}eros persistentes con tablero de tareas y mensajes{RST}\n");
                } else {
                    let n = team::cancel_all(&key, "modo equipo desactivado");
                    let closed = if n > 0 {
                        format!(", {n} compa\u{f1}eros cerrados")
                    } else {
                        String::new()
                    };
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo equipo desactivado{closed}{RST}\n");
                }
                continue;
            }
            "/orquestador" | "/orchestrator" => {
                let on = !ORCH.load(Ordering::SeqCst);
                ORCH.store(on, Ordering::SeqCst);
                let flag = mcp::orch_flag_path(&std::process::id().to_string());
                if on {
                    if let Some(d) = flag.parent() {
                        let _ = fs::create_dir_all(d);
                    }
                    let _ = fs::write(&flag, "1");
                } else {
                    let _ = fs::remove_file(&flag);
                }
                PREAMBLE.store(true, Ordering::SeqCst);
                if on {
                    say!("  {GREEN}\u{2713}{RST} {DIM}orquestador full delegation: no lee, ni edita, ni ejecuta nada; delega todo en subagentes y solo coordina y reporta{RST}\n");
                } else {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo orquestador desactivado{RST}\n");
                }
                continue;
            }
            "/yolo" => {
                acp.auto_yes = !acp.auto_yes;
                YOLO.store(acp.auto_yes, Ordering::SeqCst);
                if acp.auto_yes {
                    say!("  {AMBER}\u{2713}{RST} {DIM}modo yolo activado: aprueba todo sin preguntar (el modo plan sigue bloqueando){RST}\n");
                } else {
                    say!("  {GREEN}\u{2713}{RST} {DIM}modo yolo desactivado: vuelve a preguntar los permisos{RST}\n");
                }
                continue;
            }
            "/plan" => {
                PLAN.store(true, Ordering::SeqCst);
                PREAMBLE.store(true, Ordering::SeqCst);
                say!("  {GREEN}\u{2713}{RST} {DIM}modo plan: solo lectura, no se edita ni se ejecuta nada{RST}\n");
                continue;
            }
            "/build" | "/construir" => {
                PLAN.store(false, Ordering::SeqCst);
                PREAMBLE.store(true, Ordering::SeqCst);
                say!("  {GREEN}\u{2713}{RST} {DIM}modo build: puede editar y ejecutar{RST}\n");
                continue;
            }
            s if s == "/agents"
                || s == "/agentes"
                || s.starts_with("/agents ")
                || s.starts_with("/agentes ") =>
            {
                let rest = s.split_once(' ').map_or("", |(_, r)| r.trim());
                let (verb, arg) = rest
                    .split_once(' ')
                    .map_or((rest, ""), |(v, a)| (v, a.trim()));
                match verb {
                    "stop" | "parar" | "detener" => {
                        if arg.is_empty() {
                            say!("  {RED}\u{2717}{RST} {DIM}uso: /agents stop <id|todos>{RST}\n");
                        } else {
                            match subagent::stop_now(arg) {
                                Ok(t) => say!("  {GREEN}\u{2713}{RST} {DIM}{t}{RST}\n"),
                                Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                            }
                        }
                    }
                    "clear" | "limpiar" => {
                        say!("  {GREEN}\u{2713}{RST} {DIM}{}{RST}\n", subagent::clear());
                    }
                    _ => {
                        say!();
                        say!("  {WHITE}Tipos de subagente{RST}");
                        for (n, d) in subagent::catalog() {
                            say!("  {GOLD}{n:<20}{RST} {DIM}{d}{RST}");
                        }
                        for n in ext::agent_names() {
                            let d = ext::agent(&n)
                                .map(|(d, _, ro)| if ro { format!("solo lectura: {d}") } else { d })
                                .unwrap_or_default();
                            say!("  {GOLD}{n:<20}{RST} {DIM}{d}{RST}");
                        }
                        let lines = subagent::status_lines();
                        say!();
                        if lines.is_empty() {
                            say!("  {DIM}ning\u{fa}n subagente lanzado en esta sesi\u{f3}n{RST}");
                        } else {
                            say!("  {WHITE}En esta sesi\u{f3}n{RST}");
                            for l in lines {
                                say!("  {DIM}{}{RST}", l.chars().take(200).collect::<String>());
                            }
                        }
                        say!("  {DIM}/agents stop <id|todos> para uno \u{b7} /agents limpiar borra los terminados \u{b7} hasta {} a la vez (JARVIS_SUB_MAX){RST}\n", subagent::max_parallel());
                    }
                }
                continue;
            }
            "/ciclo" | "/ciencia" => {
                let on = !SCI.load(Ordering::SeqCst);
                SCI.store(on, Ordering::SeqCst);
                PREAMBLE.store(true, Ordering::SeqCst);
                say!(
                    "  {GREEN}\u{2713}{RST} {DIM}ciclo cientifico {}{RST}\n",
                    if on {
                        "activado: hipotesis, prueba externa y autocorreccion"
                    } else {
                        "desactivado"
                    }
                );
                continue;
            }
            "/enjambre" | "/swarm" => {
                let on = !SWARM.load(Ordering::SeqCst);
                SWARM.store(on, Ordering::SeqCst);
                PREAMBLE.store(true, Ordering::SeqCst);
                say!(
                    "  {GREEN}\u{2713}{RST} {DIM}auto-orquestacion en enjambre {}{RST}\n",
                    if on {
                        "activada: el agente inventa roles, tablero y revision"
                    } else {
                        "desactivada"
                    }
                );
                continue;
            }
            s if s == "/chain"
                || s == "/cadena"
                || s.starts_with("/chain ")
                || s.starts_with("/cadena ") =>
            {
                let rest = s.split_once(' ').map_or("", |(_, r)| r.trim());
                if rest.is_empty() {
                    say!();
                    let chains = chain::list();
                    if chains.is_empty() {
                        say!("  {DIM}sin cadenas en .jarvis/chains{RST}");
                    } else {
                        for (n, d) in chains {
                            say!("  {GOLD}{n:<14}{RST} {DIM}{d}{RST}");
                        }
                    }
                    say!();
                    continue;
                }
                let (name, tree) = rest.split_once(' ').unwrap_or((rest, ""));
                if tree.trim().is_empty() {
                    say_err!("{RED}error:{RST} uso: /chain <nombre> <arbol de revision>\n");
                    continue;
                }
                match chain::run(&json!({ "chain": name, "tree": tree })) {
                    Ok(t) => say!("\n{t}"),
                    Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                }
                continue;
            }
            "/tools" | "/herramientas" => {
                say!();
                for (n, d) in mcp::catalog() {
                    say!("  {GOLD}{n:<9}{RST} {DIM}{d}{RST}");
                }
                say!();
                continue;
            }
            "/sessions" | "/sesiones" | "/resume" => {
                let kiro = ext::kiro();
                let list = if kiro {
                    saved_sessions(&sid)
                } else {
                    match agent_sessions(&mut acp, &sid) {
                        Ok(l) => l,
                        Err(e) => {
                            say_err!(
                                "{RED}error:{RST} {} no lista sesiones: {e}\n",
                                ext::backend_name()
                            );
                            continue;
                        }
                    }
                };
                if list.is_empty() {
                    say!("  {DIM}no hay sesiones anteriores de jarvis en esta carpeta{RST}\n");
                    continue;
                }
                let names: Vec<String> = list
                    .iter()
                    .map(|s| format!("{:<10} {}", s.1, s.2))
                    .collect();
                if let Some(i) = if io::stdin().is_terminal() {
                    pick("Retomar sesi\u{f3}n", &names, 0)
                } else {
                    Some(0)
                } {
                    // el agente reenvia el historial durante session/load: se limpia antes para no borrarlo
                    if !kiro {
                        clear_screen();
                        banner();
                    }
                    match load_session(&mut acp, &list[i].0) {
                        Ok(()) => {
                            sid = list[i].0.clone();
                            if kiro {
                                clear_screen();
                                banner();
                                show_history(&mut acp, &sid);
                            }
                            say!("  {GREEN}\u{2713}{RST} {DIM}sesi\u{f3}n retomada: {} \u{00b7} modelo {}{RST}\n", list[i].2, if acp.model.is_empty() { "por defecto" } else { acp.model.as_str() });
                        }
                        Err(e) => say_err!("{RED}error:{RST} {e}\n"),
                    }
                }
                continue;
            }
            "/new" => {
                PREAMBLE.store(true, Ordering::SeqCst);
                match new_session(&mut acp) {
                    Ok(s) => {
                        sid = s;
                        tasklist::remove(&my_key());
                        clear_screen();
                        banner();
                        say!("  {DIM}nueva sesión{RST}\n");
                    }
                    Err(e) => say_err!("{RED}error:{RST} {e}"),
                }
                continue;
            }
            s if s == "/motor"
                || s.starts_with("/motor ")
                || s == "/login"
                || s.starts_with("/login ") =>
            {
                let (verb, arg) = s.split_once(' ').unwrap_or((s, ""));
                let arg = arg.trim();
                let chosen = if arg.is_empty() {
                    pick_backend(if verb == "/login" {
                        "Iniciar sesión en"
                    } else {
                        "Elegir motor"
                    })
                } else {
                    match ext::check_backend(arg) {
                        Ok(k) => Some(k),
                        Err(e) => {
                            say!("  {RED}✗{RST} {DIM}{e}{RST}\n");
                            None
                        }
                    }
                };
                let Some(key) = chosen else { continue };
                let before = ext::backend();
                if verb == "/login" {
                    // el login pide teclado y navegador: la pantalla completa no puede seguir encima
                    if ext::login_command(key).is_some() && hud::on() {
                        hud::stop();
                        say!("  {DIM}pantalla completa cerrada para el login; Real sigue en modo clásico{RST}");
                    }
                    if let Err(e) = login(key) {
                        ext::use_backend(&before);
                        say_err!("{RED}error al iniciar sesión:{RST} {e}\n");
                        continue;
                    }
                }
                ext::use_backend(key);
                match start(YOLO.load(Ordering::SeqCst)) {
                    Ok((a, s)) => {
                        acp = a;
                        sid = s;
                        PREAMBLE.store(true, Ordering::SeqCst);
                        tasklist::remove(&my_key());
                        if let Err(e) = ext::save_backend(key) {
                            say_err!("{RED}error:{RST} {e}");
                        }
                        let model = model_label();
                        say!(
                            "  {GREEN}✓{RST} {DIM}motor {} · modelo {} · sesión nueva{RST}\n",
                            ext::backend_name(),
                            if model.is_empty() {
                                "por defecto"
                            } else {
                                model.as_str()
                            }
                        );
                    }
                    Err(e) => {
                        ext::use_backend(&before);
                        set_label(&acp.model.clone());
                        set_effort_label(&acp.effort.clone());
                        say_err!("{RED}error al conectar con {key}:{RST} {e}");
                        say_err!(
                            "Sigues con {}. Si falta la sesión: /login {key}\n",
                            ext::backend_name()
                        );
                    }
                }
                continue;
            }
            _ => {}
        }
        let mut input = input;
        if input.starts_with('/') {
            match ext::handle(&input) {
                Some(ext::Act::Done) => continue,
                Some(ext::Act::Send(t)) => input = t,
                Some(ext::Act::Compact(extra)) => {
                    if let Some(why) = ext::pre_compact(&extra) {
                        say_err!("{RED}\u{2717}{RST} hook PreCompact bloque\u{f3} la compactaci\u{f3}n: {why}\n");
                        continue;
                    }
                    if compact_session(&mut acp, &mut sid, &extra) {
                        clear_screen();
                        banner();
                        say!("  {GREEN}\u{2713}{RST} {DIM}conversaci\u{f3}n compactada en una sesi\u{f3}n nueva{RST}\n");
                    }
                    continue;
                }
                None => {}
            }
        }
        auto_compact(&mut acp, &mut sid, false);
        let mark = session_len(&sid);
        let res = prompt(&mut acp, &mut sid, &input);
        // Si Kiro rechaza el turno porque la conversacion ya no cabe, se compacta y se repite una vez.
        let overflow = match &res {
            Err(e) if is_overflow(e) => Some(e.clone()),
            _ if !CANCEL.load(Ordering::SeqCst) => {
                turn_error(&sid, mark).filter(|e| is_overflow(e))
            }
            _ => None,
        };
        if let Some(why) = overflow {
            say!("  {AMBER}\u{21b3}{RST} {DIM}la conversaci\u{f3}n ya no cabe en el modelo ({}); compacto y repito el mensaje{RST}", why.chars().take(140).collect::<String>());
            if ext::pre_compact("auto").is_none() && compact_session(&mut acp, &mut sid, "") {
                say!("  {GREEN}\u{2713}{RST} {DIM}conversaci\u{f3}n compactada en una sesi\u{f3}n nueva{RST}\n");
                if let Err(e) = prompt(&mut acp, &mut sid, &input) {
                    say_err!("{RED}error:{RST} {e}\n");
                }
            }
        } else if let Err(e) = res {
            say_err!("{RED}error:{RST} {e}\n");
        }
        // Resultados de subagentes en segundo plano terminados: se los entrega al orquestador solo.
        deliver_bg(&mut acp, &mut sid);
    }
    let _ = fs::remove_file(mcp::orch_flag_path(&std::process::id().to_string()));
    subagent::shutdown_all();
    let _ = subagent::clear();
    codemode::cleanup(&my_key());
    DESKTOP.store(false, Ordering::SeqCst);
    sync_desktop();
    team::shutdown(&my_key());
    tasklist::remove(&my_key());
    hud::stop();
    say!("\n  {DIM}hasta luego{RST}\n");
    ExitCode::SUCCESS
}

// ----- texto del modelo con formato: titulos, listas, citas, codigo y negritas -----
static MD_BUF: Mutex<String> = Mutex::new(String::new());
static MD_FENCE: AtomicBool = AtomicBool::new(false);
static MD_BLOCK: AtomicBool = AtomicBool::new(true);
const MD_CODE: &str = "\x1b[38;2;222;178;120m";

fn md_inline(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut o = String::new();
    let (mut bold, mut code) = (false, false);
    let mut i = 0;
    while i < c.len() {
        if c[i] == '`' {
            code = !code;
            o.push_str(if code { MD_CODE } else { "\x1b[39m" });
            i += 1;
        } else if !code && c[i] == '*' && i + 1 < c.len() && c[i + 1] == '*' {
            bold = !bold;
            o.push_str(if bold { BOLD } else { "\x1b[22m" });
            i += 2;
        } else {
            o.push(c[i]);
            i += 1;
        }
    }
    if bold || code {
        o.push_str(RST);
    }
    o
}

fn md_line(line: &str) -> String {
    let line = line.trim_end_matches('\r');
    let t = line.trim_start();
    if t.is_empty() {
        return String::new();
    }
    let lead = if MD_BLOCK.swap(false, Ordering::SeqCst) {
        format!("{GOLD}\u{25c6}{RST} ")
    } else {
        "  ".to_string()
    };
    if t.starts_with("```") {
        let was_open = MD_FENCE.fetch_xor(true, Ordering::SeqCst);
        let lang = t.trim_start_matches('`').trim();
        return if was_open {
            format!("{lead}{DIM}\u{2570}\u{2500}{RST}")
        } else {
            format!("{lead}{DIM}\u{256d}\u{2500} {lang}{RST}")
        };
    }
    if MD_FENCE.load(Ordering::SeqCst) {
        return format!("{lead}{DIM}\u{2502}{RST} {MD_CODE}{line}{RST}");
    }
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
        return format!("{lead}{BOLD}{GOLD}{}{RST}", md_inline(t[hashes..].trim()));
    }
    if t.len() >= 3 && t.chars().all(|c| c == '-') {
        return format!("{lead}{DIM}{}{RST}", "\u{2500}".repeat(40));
    }
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
        let indent = " ".repeat(line.len() - t.len());
        return format!("{lead}{indent}{GOLD}\u{2022}{RST} {}", md_inline(rest));
    }
    if let Some(rest) = t.strip_prefix("> ") {
        return format!("{lead}{DIM}\u{258e} {}{RST}", md_inline(rest));
    }
    format!("{lead}{}", md_inline(line))
}

fn md_push(t: &str) {
    let mut lines: Vec<String> = Vec::new();
    let mut rest = String::new();
    if let Ok(mut g) = MD_BUF.lock() {
        g.push_str(t);
        while let Some(i) = g.find('\n') {
            let l: String = g.drain(..=i).collect();
            lines.push(l.trim_end_matches('\n').to_string());
        }
        rest = g.clone();
    }
    for l in lines {
        say!("{}", md_line(&l));
    }
    io::stdout().flush().ok();
    hud::partial(&md_preview(&rest));
}

/// Como md_line pero sin tocar el estado de bloque: muestra la linea que todavia esta llegando.
fn md_preview(rest: &str) -> String {
    if rest.trim().is_empty() {
        return String::new();
    }
    let lead = if MD_BLOCK.load(Ordering::SeqCst) {
        format!("{GOLD}\u{25c6}{RST} ")
    } else {
        "  ".to_string()
    };
    if MD_FENCE.load(Ordering::SeqCst) {
        return format!("{lead}{DIM}\u{2502}{RST} {MD_CODE}{rest}{RST}");
    }
    format!("{lead}{}", md_inline(rest))
}

fn md_flush() {
    let rest = match MD_BUF.lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => String::new(),
    };
    hud::partial("");
    if !rest.is_empty() {
        say!("{}", md_line(&rest));
        io::stdout().flush().ok();
    }
    MD_FENCE.store(false, Ordering::SeqCst);
    MD_BLOCK.store(true, Ordering::SeqCst);
}

/// Quita el aviso de rechazo de Kiro de la linea de markdown que todavia no se ha pintado (llega
/// sin salto de linea, asi que siempre esta aqui cuando llega el model_fallback).
fn md_strip_refusal() {
    if let Ok(mut g) = MD_BUF.lock() {
        let (kept, found) = refusal::strip_notice(&g);
        if found {
            *g = if kept.trim().is_empty() {
                String::new()
            } else {
                kept
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_replaces_contents_without_leftover_temp() {
        let dir = env::temp_dir().join(format!("real-atomic-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        write_atomic(&path, br#"{"ok":true}"#).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"ok":true}"#);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn terminate_child_stops_and_reaps_active_process() {
        let mut child = if cfg!(windows) {
            Command::new("cmd")
                .args(["/C", "ping", "-n", "6", "127.0.0.1"])
                .spawn()
                .unwrap()
        } else {
            Command::new("sh").args(["-c", "sleep 5"]).spawn().unwrap()
        };
        let _status = terminate_child(&mut child).unwrap();
        assert!(child.try_wait().unwrap().is_some());
    }

    fn line(v: Value) -> String {
        json!({ "payload": v }).to_string()
    }

    #[test]
    fn transcript_keeps_first_request_and_newest_turns_within_budget() {
        let mut log = vec![line(
            json!({ "type": "user", "content": "You are jarvis-code, preambulo\n\n\nhaz el login" }),
        )];
        for i in 0..200 {
            log.push(line(json!({ "type": "assistant", "operationType": "Say", "content": format!("paso {i} {}", "x".repeat(100)) })));
            log.push(line(json!({ "type": "tool_call", "toolName": "jarvis/read", "args": { "path": format!("f{i}.rs") } })));
            log.push(line(
                json!({ "type": "tool_result", "content": "y".repeat(2000) }),
            ));
        }
        log.push(line(json!({ "type": "user", "content": SUMMARY_ASK })));
        let (head, tail) = transcript(&log.join("\n"), 20_000);
        assert_eq!(head, "[User]: haz el login");
        assert!(head.len() + tail.len() <= 20_000);
        assert!(tail.contains("paso 199"));
        assert!(!tail.contains("paso 0 "));
        assert!(!tail.contains(SUMMARY_ASK));
        assert!(
            tail.lines().all(|l| l.len() < 700),
            "los resultados de herramientas van recortados"
        );
    }

    #[test]
    fn refusal_notice_is_dropped_from_the_unprinted_line() {
        // Regresion: el aviso de Kiro y la respuesta del modelo de respaldo salian pegados
        // ("...try a different approach.Blender 5.3 confirmado").
        let notice = "The model cannot continue this conversation. Please try again, or rewind the conversation to an earlier point and try a different approach.";
        *MD_BUF.lock().unwrap() = format!("Voy a modelar {notice}");
        md_strip_refusal();
        assert_eq!(MD_BUF.lock().unwrap().as_str(), "Voy a modelar ");
        *MD_BUF.lock().unwrap() = notice.to_string();
        md_strip_refusal();
        assert_eq!(MD_BUF.lock().unwrap().as_str(), "");
        *MD_BUF.lock().unwrap() = "texto normal sin aviso".to_string();
        md_strip_refusal();
        assert_eq!(MD_BUF.lock().unwrap().as_str(), "texto normal sin aviso");
        MD_BUF.lock().unwrap().clear();
    }

    #[test]
    fn readable_history_keeps_the_goal_and_the_current_state_when_it_does_not_fit() {
        let mut log = String::new();
        for i in 0..400 {
            log.push_str(&line(
                json!({ "type": "user", "content": format!("paso {i} {}", "x".repeat(200)) }),
            ));
            log.push('\n');
        }
        let out = readable_history(&log, 8_000);
        assert!(
            out.contains("paso 0 "),
            "se guarda el principio (el objetivo)"
        );
        assert!(
            out.contains("paso 399"),
            "se guarda el final (el estado actual)"
        );
        assert!(out.contains("[...]"), "el medio que no cabe se marca");
        assert!(out.len() <= 8_000 + 10);
    }

    #[test]
    fn history_chunks_never_exceed_the_engram_observation_limit() {
        let long = "a".repeat(120_000);
        let parts = chunks_by_bytes(&long, 45_000);
        assert!(parts.len() >= 3);
        assert!(parts.iter().all(|p| p.len() <= 45_000));
        assert_eq!(parts.concat(), long);
        // No corta caracteres multibyte (cada "á" ocupa 2 bytes).
        let accents = "á".repeat(30_000);
        let parts = chunks_by_bytes(&accents, 4_001);
        assert!(parts.iter().all(|p| p.len() <= 4_001));
        assert_eq!(parts.concat(), accents);
    }

    #[test]
    fn carry_keeps_the_goal_and_the_next_steps_without_filling_the_context() {
        env::remove_var("JARVIS_CARRY_CHARS");
        let mut summary = String::from("## Goal\nhacer X\n");
        summary.push_str(&"d".repeat(30_000));
        summary.push_str("\n## Next steps\nterminar Y\n");
        let carry = carry_from_summary(&summary);
        assert!(carry.starts_with("## Goal"), "se guarda el objetivo");
        assert!(
            carry.contains("terminar Y"),
            "se guardan los pasos siguientes"
        );
        assert!(
            carry.contains("[...]"),
            "el medio va a engram, no a la sesion nueva"
        );
        assert!(
            carry.contains("engram"),
            "la sesion nueva sabe donde buscar el resto"
        );
        assert!(
            carry.chars().count() <= 12_000 + 120,
            "el resumen que se lleva la sesion nueva va acotado ({} car.)",
            carry.chars().count()
        );
    }

    #[test]
    fn short_summaries_go_whole_and_zero_disables_the_carry() {
        env::remove_var("JARVIS_CARRY_CHARS");
        assert_eq!(carry_from_summary("  ## Goal\ncorto  "), "## Goal\ncorto");
        env::set_var("JARVIS_CARRY_CHARS", "0");
        assert_eq!(carry_from_summary("## Goal\ncorto"), "");
        env::remove_var("JARVIS_CARRY_CHARS");
    }

    #[test]
    fn raw_history_is_not_dumped_into_engram_by_default() {
        env::remove_var("JARVIS_ENGRAM_HISTORY");
        assert_eq!(engram_history_budget(), 0);
        env::set_var("JARVIS_ENGRAM_HISTORY", "45000");
        assert_eq!(engram_history_budget(), 45_000);
        env::remove_var("JARVIS_ENGRAM_HISTORY");
    }

    #[test]
    fn stale_tool_output_estimate_never_outgrows_a_quarter_of_the_window_above_the_real_measure() {
        env::set_var("JARVIS_CTX_WINDOW", "400000");
        ext::reset_tokens();
        set_real_ctx(Some(109_408));
        ext::add_chars(50_000_000);
        let used = ctx_used();
        env::remove_var("JARVIS_CTX_WINDOW");
        assert_eq!(used, 109_408 + 400_000 / 4);
    }

    #[test]
    fn el_modo_solo_codemode_pide_scripts_y_oculta_el_resto() {
        assert!(CODEMODE_PROMPT.contains("only tools that exist for you are codemode and todo"));
        assert!(CODEMODE_PROMPT.contains("tools.bash"));
        for tool in ["read", "write", "edit", "bash", "subagent", "harness"] {
            assert!(!codemode::visible(tool), "{tool} tiene que quedar oculta");
        }
        assert!(codemode::visible("codemode"));
    }

    #[test]
    fn client_advertises_acp_compaction_updates() {
        assert!(client_capabilities()["session"]["compaction"].is_object());
    }

    #[test]
    fn autocompact_triggers_at_the_limit_but_not_when_disabled() {
        assert!(!reaches_compaction_limit(399_999, 400_000));
        assert!(reaches_compaction_limit(400_000, 400_000));
        assert!(reaches_compaction_limit(1_230_000, 400_000));
        assert!(!reaches_compaction_limit(1_230_000, 0));
    }

    #[test]
    fn a_context_cut_compacts_even_when_the_fresh_measure_is_just_below_the_limit() {
        // Medida fresca 331k con limite 400k: el caso del turno que se cortaba, se reanudaba y
        // acababa en error sin compactar nunca.
        assert_eq!(after_limit(331_000, 400_000, 0, 0), AfterLimit::Compact);
        assert_eq!(after_limit(331_000, 400_000, 1, 0), AfterLimit::Compact);
        // Kiro compacto sola mientras corria el turno: se reanuda una vez, luego compacta.
        assert_eq!(after_limit(120_000, 400_000, 0, 0), AfterLimit::Resume);
        assert_eq!(after_limit(120_000, 400_000, 1, 0), AfterLimit::Compact);
        // Dos compactaciones fallidas: error claro en vez de seguir cortando el turno.
        assert_eq!(
            after_limit(331_000, 400_000, 0, COMPACT_ATTEMPTS),
            AfterLimit::GiveUp
        );
        // Autocompact apagado (limite 0): nunca se reanuda por "claramente por debajo".
        assert_eq!(after_limit(100, 0, 0, 0), AfterLimit::Compact);
    }

    #[test]
    fn image_attachments_become_acp_content_blocks() {
        let images = vec![clipboard::Attachment {
            data: "aGVsbG8=".to_string(),
            mime_type: "image/png",
            width: 1,
            height: 1,
        }];
        let blocks = prompt_blocks("mira", &images);
        assert_eq!(blocks[0], json!({ "type": "text", "text": "mira" }));
        assert_eq!(
            blocks[1],
            json!({ "type": "image", "mimeType": "image/png", "data": "aGVsbG8=" })
        );
    }

    #[test]
    fn overflow_errors_are_recognised() {
        assert!(is_overflow("Input is too long for requested model."));
        assert!(is_overflow(
            "{\"code\":-32603,\"message\":\"prompt is too long: 210000 tokens > 200000 maximum\"}"
        ));
        assert!(is_overflow(
            "This model's maximum context length is 128000 tokens"
        ));
        assert!(!is_overflow("You've reached your monthly usage limit."));
        assert!(!is_overflow("A network error occurred."));
    }

    #[test]
    fn los_modelos_claude_llevan_un_millon() {
        // La barra decia 200k con Claude, que tiene un millon.
        for m in [
            "claude-opus-5.5",
            "claude-sonnet-4-5-20250929",
            "Claude Sonnet 4.5",
            "claude-haiku-4.5",
            "fable-5",
            "opus-1m_v2",
        ] {
            assert_eq!(window_for(m, "claude"), 1_000_000, "{m} tiene que ser 1M");
        }
        // Modelos de otros motores con su contexto real.
        assert_eq!(window_for("gpt-5.1-codex", "codex"), 400_000);
        assert_eq!(window_for("gemini-3-pro", "gemini"), 1_000_000);
        // GPT-6: 1.05M con nombre en clave incluido.
        assert_eq!(window_for("gpt-6.2-astra", "codex"), 1_050_000);
        assert_eq!(window_for("gpt-6-luna", "codex"), 1_050_000);
        assert_eq!(window_for("gpt-6.2-sol", "codex"), 1_050_000);
        // GPT-5.x: 400K. GPT-4.1: 1M. GPT-4o: 128K. o3: 200K.
        assert_eq!(window_for("gpt-5.1", "codex"), 400_000);
        assert_eq!(window_for("gpt-5.6-terra", "codex"), 1_050_000);
        assert_eq!(window_for("gpt-4.1", "codex"), 1_000_000);
        assert_eq!(window_for("gpt-4o", "codex"), 128_000);
        assert_eq!(window_for("o3", "codex"), 200_000);
        assert_eq!(window_for("o4-mini", "codex"), 200_000);
        // "auto": manda el motor.
        assert_eq!(window_for("auto", "claude"), 1_000_000);
        assert_eq!(window_for("auto", "claude-console"), 1_000_000);
        assert_eq!(window_for("auto", "kiro"), 200_000);
    }

    #[test]
    fn usage_update_de_acp_fija_la_ventana_real() {
        REAL_WIN.store(0, Ordering::SeqCst);
        note_usage(&serde_json::json!(
            {"sessionUpdate": "usage_update", "used": 53000, "size": 1_050_000}
        ));
        assert_eq!(REAL_WIN.load(Ordering::SeqCst), 1_050_000);
        // El `used` del agente entra como medida real del contexto.
        assert!(REAL_CTX.lock().unwrap().is_some());
        // Decimales tambien valen; un size 0 no toca la ventana.
        note_usage(&serde_json::json!({"used": 53000.0, "size": 0}));
        assert_eq!(REAL_WIN.load(Ordering::SeqCst), 1_050_000);
        // Sin numeros validos no rompe nada.
        note_usage(&serde_json::json!({"sessionUpdate": "usage_update"}));
        assert_eq!(REAL_WIN.load(Ordering::SeqCst), 1_050_000);
        REAL_WIN.store(0, Ordering::SeqCst);
        set_real_ctx(None);
    }

    #[test]
    fn la_ventana_real_de_acp_manda_sobre_la_estimacion() {
        REAL_WIN.store(0, Ordering::SeqCst);
        CTX_WIN.store(400_000, Ordering::SeqCst);
        assert_eq!(ctx_window(), 400_000);
        REAL_WIN.store(1_050_000, Ordering::SeqCst);
        assert_eq!(ctx_window(), 1_050_000);
        REAL_WIN.store(0, Ordering::SeqCst);
        CTX_WIN.store(0, Ordering::SeqCst);
    }

    #[test]
    fn cambiar_de_modelo_tira_la_ventana_real_medida() {
        REAL_WIN.store(1_050_000, Ordering::SeqCst);
        set_label("gpt-6.2-sol");
        assert_eq!(REAL_WIN.load(Ordering::SeqCst), 0);
        // El mismo modelo no la tira.
        note_usage(&serde_json::json!({"used": 1000, "size": 1_050_000}));
        set_label("gpt-6.2-sol");
        assert_eq!(REAL_WIN.load(Ordering::SeqCst), 1_050_000);
        REAL_WIN.store(0, Ordering::SeqCst);
        set_real_ctx(None);
    }

    #[test]
    fn summary_budget_scales_with_window() {
        assert_eq!(summary_budget(200_000), 300_000);
        assert_eq!(summary_budget(1_000_000), 1_200_000);
        assert_eq!(summary_budget(8_000), 60_000);
    }

    #[test]
    fn saved_model_reads_session_json() {
        let root = env::temp_dir().join(format!("real_kiro_test_{}", std::process::id()));
        let dir = root.join("sessions").join("abc123").join("sess_prueba-1");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.json"),
            r#"{"modelId":"claude-opus-5.5","effortLevel":"xhigh"}"#,
        )
        .unwrap();
        fs::write(dir.join("messages.jsonl"), "{\"payload\":{\"type\":\"session_metadata\",\"key\":\"contextUsage\",\"value\":{\"usagePercentage\":12.5}}}\n").unwrap();
        env::set_var("JARVIS_KIRO_HOME", &root);
        let got = saved_model("sess_prueba-1");
        let tail = session_tail("prueba-1", 1024).unwrap_or_default();
        env::remove_var("JARVIS_KIRO_HOME");
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            got,
            (
                Some("claude-opus-5.5".to_string()),
                Some("xhigh".to_string())
            )
        );
        assert!(tail.contains("usagePercentage"));
    }
}

#[test]
fn limit_is_anticipated_before_it_is_reached() {
    // 400k de limite: con un turno que crecio 5k se avisa al 90% (margen minimo del 10%).
    assert!(!reaches_limit_soon(350_000, 400_000, 5_000));
    assert!(reaches_limit_soon(360_000, 400_000, 5_000));
    // Si el ultimo turno crecio mas que ese margen, se avisa antes.
    assert!(reaches_limit_soon(340_000, 400_000, 80_000));
    assert!(!reaches_limit_soon(300_000, 400_000, 80_000));
    // Ventanas pequenas: el margen minimo de 2k manda.
    assert!(reaches_limit_soon(18_000, 20_000, 0));
    assert!(!reaches_limit_soon(17_000, 20_000, 0));
    // Con autocompact apagado (limite 0) nunca se anticipa.
    assert!(!reaches_limit_soon(9_999_999, 0, 999_999));
}

#[test]
fn context_usage_reads_the_newest_complete_line() {
    // Kiro escribe contextUsage mientras trabaja; al leer el final del archivo puede caer una
    // linea a medias. Hay que coger la ultima completa, no rendirse.
    let tail = concat!(
            "{\"payload\":{\"type\":\"session_metadata\",\"key\":\"contextUsage\",\"value\":{\"usagePercentage\":63.3524}}}\n",
            "{\"payload\":{\"type\":\"user\",\"content\":\"hola\"}}\n",
            "{\"payload\":{\"type\":\"session_metadata\",\"key\":\"contextUsage\",\"value\":{\"usagePer"
        );
    assert_eq!(last_context_pct(tail), Some(63.3524));
    assert_eq!(
            last_context_pct(
                "{\"payload\":{\"type\":\"session_metadata\",\"key\":\"contextUsage\",\"value\":{\"usagePercentage\":41.5}}}\n"
            ),
            Some(41.5)
        );
    assert_eq!(last_context_pct("{\"payload\":{\"type\":\"user\"}}"), None);
}

// ----- perfiles propios del CLI: /real:profiles -----

fn prof_args(s: &str) -> Option<String> {
    let s = s.trim();
    let (command, rest) = match s.split_once(' ') {
        Some((c, r)) => (c, r.trim()),
        None => (s, ""),
    };
    let names = [
        "/real:profiles",
        "/real:perfiles",
        "/profiles",
        "/perfiles",
        "/perfil",
    ];
    names
        .iter()
        .any(|n| command.eq_ignore_ascii_case(n))
        .then(|| rest.to_string())
}

fn current_profile(acp: &Acp, name: String, note: String) -> profiles::Profile {
    let mode = if ORCH.load(Ordering::SeqCst) {
        "orquestador"
    } else if PLAN.load(Ordering::SeqCst) {
        "plan"
    } else {
        "build"
    };
    let model = if acp.model.is_empty() {
        model_label()
    } else {
        acp.model.clone()
    };
    profiles::Profile {
        name,
        model,
        effort: acp.effort.clone(),
        mode: mode.to_string(),
        autonomo: AUTO.load(Ordering::SeqCst),
        codemode: CODEMODE.load(Ordering::SeqCst),
        equipo: team::enabled(&my_key()),
        autocompact: AUTO_PCT.load(Ordering::SeqCst),
        note,
    }
}

fn apply_profile(acp: &mut Acp, sid: &str, profile: &profiles::Profile) {
    let key = my_key();
    if !profile.model.is_empty() && profile.model != acp.model {
        if let Err(e) = acp.set_model(sid, &profile.model) {
            say_err!(
                "{RED}error:{RST} no pude poner el modelo {}: {e}\n",
                profile.model
            );
        }
    }
    if !profile.effort.is_empty() && profile.effort != acp.effort {
        if acp.efforts.is_empty() || acp.efforts.contains(&profile.effort) {
            if let Err(e) = acp.set_effort(sid, &profile.effort) {
                say_err!(
                    "{RED}error:{RST} no pude poner el pensamiento {}: {e}\n",
                    profile.effort
                );
            }
        } else {
            say!(
                "  {DIM}este modelo no admite el pensamiento {} del perfil{RST}\n",
                profile.effort
            );
        }
    }
    PLAN.store(profile.mode == "plan", Ordering::SeqCst);
    let orchestrator = profile.mode == "orquestador";
    ORCH.store(orchestrator, Ordering::SeqCst);
    let flag = mcp::orch_flag_path(&key);
    if orchestrator {
        if let Some(dir) = flag.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&flag, "1");
    } else {
        let _ = fs::remove_file(&flag);
    }
    AUTO.store(profile.autonomo, Ordering::SeqCst);
    if CODEMODE.load(Ordering::SeqCst) != profile.codemode {
        CODEMODE.store(profile.codemode, Ordering::SeqCst);
        sync_codemode();
    }
    if team::enabled(&key) != profile.equipo {
        if !team::set_enabled(&key, profile.equipo) {
            say_err!("{RED}error:{RST} no pude guardar la marca del modo equipo\n");
        } else if !profile.equipo {
            team::cancel_all(&key, "perfil sin modo equipo");
        }
    }
    if AUTO_PCT.load(Ordering::SeqCst) != profile.autocompact
        && !set_autocompact(profile.autocompact)
    {
        say!("  {DIM}no pude guardar el autocompact del perfil en disco{RST}\n");
    }
    PREAMBLE.store(true, Ordering::SeqCst);
    say!(
        "  {GREEN}\u{2713}{RST} {GOLD}{BOLD}perfil {}{RST} {DIM}\u{2502} {}{RST}\n",
        profile.name,
        profiles::line(profile)
    );
}

#[cfg(test)]
mod model_names_tests {
    use super::*;

    #[test]
    fn opencode_models_show_friendly_name_and_fallback_keeps_value() {
        // lo que manda opencode en configOptions: value + name
        note_model_name("opencode/big-pickle", "opencode/Big Pickle");
        assert_eq!(model_display("opencode/big-pickle"), "opencode/Big Pickle");
        // sin nombre registrado se muestra el valor de siempre
        assert_eq!(model_display("claude-sonnet-5.5"), "claude-sonnet-5.5");
        // nombre igual al valor o vacio: no se guarda nada
        note_model_name("x", "x");
        note_model_name("y", "");
        note_model_name("", "z");
        assert_eq!(model_display("x"), "x");
        assert_eq!(model_display("y"), "y");
        assert_eq!(model_display(""), "");
    }
}

#[cfg(test)]
mod pretty_error_tests {
    use super::*;

    #[test]
    fn limite_gratuito_se_explica_y_el_resto_queda_intacto() {
        let e = json!({
            "code": -32603,
            "message": "Internal error: Free usage limit reached. Connect a provider or subscribe.",
            "data": { "errorName": "provider.free-limit", "service": "session" }
        });
        let s = pretty_error(&e);
        assert!(s.contains("l\u{ed}mite gratuito"));
        assert!(!s.contains("Internal error"));
        // error desconocido: igual que antes, JSON completo para depurar
        let e2 = json!({ "code": -32603, "message": "Internal error: boom" });
        assert_eq!(pretty_error(&e2), e2.to_string());
    }
}
