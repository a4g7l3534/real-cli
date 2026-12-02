//! Interfaz a pantalla completa con aspecto de terminal CRT ambar.
//!
//! Cabecera con el logo y el estado del agente, ventana "agentic" con el registro, paneles con
//! metricas reales a la derecha (velocidad del stream, herramientas, contexto, CPU y RAM) y la caja
//! de entrada abajo. Solo el hilo de dibujo escribe en la terminal: el resto del programa manda
//! lineas con out() y pide entradas con read_line(), pick() y ask(), que esperan al hilo de teclado.
//! Sin terminal (tuberias, `real "tarea"`) o con --classic, out() cae a println y main.rs usa la
//! interfaz de siempre.

use crossterm::{
    cursor::{SetCursorStyle, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
    },
    execute,
    terminal::{
        self, DisableLineWrap, EnableLineWrap, EnterAlternateScreen, LeaveAlternateScreen, SetTitle,
    },
};
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

// ---------- paleta ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Rgb(u8, u8, u8);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Style {
    fg: Rgb,
    bg: Option<Rgb>,
    bold: bool,
}

const fn st(fg: Rgb) -> Style {
    Style {
        fg,
        bg: None,
        bold: false,
    }
}

const fn stb(fg: Rgb) -> Style {
    Style {
        fg,
        bg: None,
        bold: true,
    }
}

const fn on_bg(fg: Rgb, bg: Rgb, bold: bool) -> Style {
    Style {
        fg,
        bg: Some(bg),
        bold,
    }
}

// Fondo con lineas alternas apenas distintas: da el barrido de un monitor CRT sin molestar al leer.
const BG: Rgb = Rgb(13, 13, 11);
const BG2: Rgb = Rgb(18, 17, 13);
/// Acento frio para estados "vivos" (contraste del oro).
const TEAL: Rgb = Rgb(116, 198, 206);
const FG: Rgb = Rgb(232, 200, 104);
const HI: Rgb = Rgb(255, 224, 128);
const DIM: Rgb = Rgb(156, 132, 72);
const FAINT: Rgb = Rgb(84, 72, 38);
const EDGE: Rgb = Rgb(200, 168, 76);
const BAR: Rgb = Rgb(64, 54, 24);
const POP: Rgb = Rgb(27, 24, 12);
const OK: Rgb = Rgb(140, 214, 98);
const BAD: Rgb = Rgb(255, 102, 76);
const WARN: Rgb = Rgb(255, 156, 48);
const BASE: Style = st(FG);

const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const PROMPT: &str = "real-cli > ";
const TAG_W: usize = 14;
const MAX_ENTRIES: usize = 6000;
const HIST: usize = 240;

// ---------- contrato con main.rs ----------

/// Lo que la cabecera y los paneles muestran del estado del agente. main.rs lo arma en cada cuadro.
pub struct Status {
    pub model: String,
    pub effort: String,
    pub mode: &'static str,
    pub auto: bool,
    /// Revision previa: la respuesta se repasa antes de mostrarla.
    pub review: bool,
    pub yolo: bool,
    pub agent: String,
    pub ctx_used: usize,
    pub ctx_win: usize,
    pub auto_pct: usize,
    /// Resumen del modo equipo ("EQUIPO 1/2 trabajando · 3/5 tareas"); vacio si esta apagado.
    pub team: String,
    /// Lista persistente del trabajo actual: (contenido, pending|in_progress|review|completed).
    pub todos: Vec<(String, String)>,
}

/// Funciones de main.rs que la interfaz necesita sin depender de sus estaticos.
pub struct Hooks {
    pub status: fn() -> Status,
    pub suggest: fn(&str) -> Vec<(&'static str, &'static str)>,
    pub cycle_agent: fn(),
}

// ---------- estado ----------

type Row = Vec<(char, Style)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tag {
    Run,
    Ok,
    Fail,
    Stop,
}

struct Entry {
    cells: Row,
    tag: Option<Tag>,
    rows: Vec<Row>,
    rows_w: usize,
}

impl Entry {
    fn new(cells: Row, tag: Option<Tag>) -> Entry {
        Entry {
            cells,
            tag,
            rows: Vec::new(),
            rows_w: 0,
        }
    }

    // Las lineas con etiqueta ([OK], [FALLÓ]...) dejan libre el hueco de la derecha para ella.
    fn ensure(&mut self, w: usize) {
        if self.rows_w == w && !self.rows.is_empty() {
            return;
        }
        let ww = if self.tag.is_some() {
            w.saturating_sub(TAG_W).max(8)
        } else {
            w
        };
        self.rows = wrap(&self.cells, ww);
        self.rows_w = w;
    }
}

struct Pick {
    title: String,
    items: Vec<String>,
    current: usize,
    sel: usize,
    tx: Sender<Option<usize>>,
}

struct Ask {
    title: String,
    detail: Vec<Row>,
    tx: Sender<char>,
}

struct Ui {
    entries: Vec<Entry>,
    base: u64,
    ids: HashMap<String, u64>,
    scroll: usize,
    log_w: usize,
    log_h: usize,
    partial: String,
    busy: Option<Instant>,
    busy_stamp: String,
    label: String,
    can_cancel: bool,
    cancelling: bool,
    running: Vec<(String, String)>,
    buf: Vec<char>,
    cur: usize,
    sel: usize,
    hidx: Option<usize>,
    history: Vec<String>,
    want_line: Option<Sender<Option<String>>>,
    pick: Option<Pick>,
    ask: Option<Ask>,
    panel: bool,
    dirty: bool,
    started: Instant,
    connected: bool,
    task: String,
    cwd: String,
    bucket: usize,
    last_stream: Option<Instant>,
    last_sample: Instant,
    tps: VecDeque<f32>,
    peak: f32,
    cpu: VecDeque<f32>,
    mem: Option<(u64, u64)>,
    ok: usize,
    bad: usize,
    /// Primer elemento visible de la lista de tareas y de la de subagentes.
    todo_scroll: usize,
    todo_total: usize,
    agents_scroll: usize,
    agents_total: usize,
    todo_rect: Option<Rect>,
    agents_rect: Option<Rect>,
    subs: Vec<crate::subagent::SubInfo>,
    subs_at: Instant,
    clicks: Vec<(Rect, String)>,
    sub_view: Option<String>,
    sub_scroll: usize,
    sub_text: Option<(Instant, String)>,
    /// Aviso efimero dentro de la vista de chat del subagente (p. ej. "mensaje entregado").
    sub_notice: Option<(Instant, String)>,
    /// La animacion de intro ya se vio o se salto con una tecla (o REAL_INTRO=0).
    intro_done: bool,
    /// Razonamiento que el modelo esta escribiendo ahora: se pinta aparte, no en el registro.
    thought: String,
    /// Ultima actividad de cada subagente (id -> linea), para el panel sin inundar el registro.
    sub_act: HashMap<String, String>,
    /// Mensajes del usuario en cola mientras el orquestador trabaja.
    queued: usize,
}

impl Ui {
    fn new(cwd: String) -> Ui {
        let mut ui = Ui {
            entries: Vec::new(),
            base: 0,
            ids: HashMap::new(),
            scroll: 0,
            log_w: 0,
            log_h: 0,
            partial: String::new(),
            busy: None,
            busy_stamp: String::new(),
            label: String::new(),
            can_cancel: false,
            cancelling: false,
            running: Vec::new(),
            buf: Vec::new(),
            cur: 0,
            sel: 0,
            hidx: None,
            history: Vec::new(),
            want_line: None,
            pick: None,
            ask: None,
            panel: true,
            dirty: true,
            started: Instant::now(),
            connected: false,
            task: String::new(),
            cwd,
            bucket: 0,
            last_stream: None,
            last_sample: Instant::now(),
            tps: VecDeque::new(),
            peak: 0.0,
            cpu: VecDeque::new(),
            mem: None,
            ok: 0,
            bad: 0,
            todo_scroll: 0,
            todo_total: 0,
            agents_scroll: 0,
            agents_total: 0,
            todo_rect: None,
            agents_rect: None,
            subs: Vec::new(),
            subs_at: Instant::now() - Duration::from_secs(10),
            clicks: Vec::new(),
            sub_view: None,
            sub_scroll: 0,
            sub_text: None,
            sub_notice: None,
            intro_done: std::env::var("REAL_INTRO")
                .map(|v| matches!(v.as_str(), "0" | "off" | "no"))
                .unwrap_or(false),
            thought: String::new(),
            sub_act: HashMap::new(),
            queued: 0,
        };
        ui.system(&format!(
            "REAL CLI v{} \u{00b7} cliente ACP de {}",
            env!("CARGO_PKG_VERSION"),
            crate::ext::backend_name()
        ));
        ui
    }

    fn push(&mut self, cells: Row, tag: Option<Tag>, id: Option<&str>) {
        let mut e = Entry::new(cells, tag);
        if self.log_w > 0 {
            e.ensure(self.log_w);
            // Si el usuario esta leyendo mas arriba, la vista no se mueve cuando llega texto nuevo.
            if self.scroll > 0 {
                self.scroll += e.rows.len();
            }
        }
        if let Some(id) = id {
            self.ids
                .insert(id.to_string(), self.base + self.entries.len() as u64);
        }
        self.entries.push(e);
        if self.entries.len() > MAX_ENTRIES {
            let n = MAX_ENTRIES / 5;
            self.entries.drain(..n);
            self.base += n as u64;
            self.ids.retain(|_, v| *v >= self.base);
        }
        self.dirty = true;
    }

    fn system(&mut self, msg: &str) {
        let mut c: Row = Vec::new();
        seg(&mut c, "  ", BASE);
        seg(&mut c, &stamp(), st(DIM));
        seg(&mut c, " ", BASE);
        seg(&mut c, "[SISTEMA]", stb(FG));
        seg(&mut c, " ", BASE);
        seg(&mut c, msg, st(FG));
        self.push(c, None, None);
    }

    fn entry_mut(&mut self, id: &str) -> Option<&mut Entry> {
        let seq = *self.ids.get(id)?;
        let i = seq.checked_sub(self.base)? as usize;
        self.entries.get_mut(i)
    }

    fn insert(&mut self, c: char) {
        self.buf.insert(self.cur, c);
        self.cur += 1;
    }

    fn insert_text(&mut self, text: &str) {
        for character in text.chars().filter(|character| *character != '\r') {
            self.insert(character);
        }
        self.sel = 0;
        self.hidx = None;
    }

    fn clear_input(&mut self) {
        self.buf.clear();
        self.cur = 0;
        self.sel = 0;
        self.hidx = None;
    }

    fn finish(&mut self, r: Option<String>) {
        if let Some(tx) = self.want_line.take() {
            let _ = tx.send(r);
        }
    }

    fn sample(&mut self, cpu: Option<f32>, mem: Option<(u64, u64)>) {
        let dt = self.last_sample.elapsed().as_secs_f32().max(0.1);
        self.last_sample = Instant::now();
        // Kiro no manda tokens: se estiman como caracteres / 4, igual que el contador de contexto.
        let tps = self.bucket as f32 / 4.0 / dt;
        self.bucket = 0;
        push_cap(&mut self.tps, tps);
        self.peak = self.peak.max(tps);
        if let Some(c) = cpu {
            push_cap(&mut self.cpu, c.clamp(0.0, 100.0));
        }
        if mem.is_some() {
            self.mem = mem;
        }
    }
}

fn push_cap(q: &mut VecDeque<f32>, v: f32) {
    q.push_back(v);
    while q.len() > HIST {
        q.pop_front();
    }
}

fn seg(row: &mut Row, s: &str, style: Style) {
    row.extend(s.chars().map(|c| (c, style)));
}

static ON: AtomicBool = AtomicBool::new(false);
static ESC: AtomicBool = AtomicBool::new(false);
static UI: Mutex<Option<Ui>> = Mutex::new(None);
static DRAW: Mutex<()> = Mutex::new(());
static HOOKS: OnceLock<Hooks> = OnceLock::new();

fn lock() -> MutexGuard<'static, Option<Ui>> {
    UI.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    lock().as_mut().map(f)
}

// ---------- API publica ----------

pub fn on() -> bool {
    ON.load(Ordering::SeqCst)
}

/// Entra en la pantalla completa. Devuelve false (y no toca la terminal) si no hay terminal o es muy pequeña.
pub fn start(hooks: Hooks) -> bool {
    if on() || !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return false;
    }
    let Ok((w, h)) = terminal::size() else {
        return false;
    };
    if w < 60 || h < 18 {
        return false;
    }
    if HOOKS.set(hooks).is_err() || terminal::enable_raw_mode().is_err() {
        return false;
    }
    let mut out = io::stdout();
    if execute!(
        out,
        EnterAlternateScreen,
        DisableLineWrap,
        EnableBracketedPaste,
        SetTitle(format!("REAL CLI v{}", env!("CARGO_PKG_VERSION"))),
        SetCursorStyle::SteadyBlock
    )
    .is_err()
    {
        let _ = terminal::disable_raw_mode();
        return false;
    }
    // La rueda del raton desplaza el registro. En Windows Terminal, Mayus+arrastrar sigue seleccionando texto.
    let _ = execute!(out, EnableMouseCapture);
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    *lock() = Some(Ui::new(cwd));
    ON.store(true, Ordering::SeqCst);
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if ON.swap(false, Ordering::SeqCst) {
            restore();
        }
        prev(info);
    }));
    thread::spawn(render_loop);
    thread::spawn(input_loop);
    true
}

fn restore() {
    let mut out = io::stdout();
    let _ = execute!(
        out,
        DisableBracketedPaste,
        DisableMouseCapture,
        EnableLineWrap,
        SetCursorStyle::DefaultUserShape,
        Show,
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();
}

/// Sale de la pantalla completa y deja la terminal como estaba. Se puede llamar varias veces.
pub fn stop() {
    if !ON.swap(false, Ordering::SeqCst) {
        return;
    }
    let _d = DRAW.lock().unwrap_or_else(|e| e.into_inner());
    restore();
}

/// Una o varias lineas (con colores ANSI) para el registro; sin interfaz, println.
pub fn out(s: &str) {
    if !on() {
        println!("{s}");
        return;
    }
    with(|ui| {
        for l in s.split('\n') {
            ui.push(parse(l, BASE), None, None);
        }
    });
}

/// Como out(), pero sin interfaz va a stderr.
pub fn err(s: &str) {
    if !on() {
        eprintln!("{s}");
        return;
    }
    out(s);
}

/// Linea de una herramienta que empieza: lleva la etiqueta [EN CURSO] hasta que llega tool_end().
pub fn tool(id: &str, title: &str, line: &str) {
    if !on() {
        println!("{line}");
        return;
    }
    with(|ui| {
        ui.push(parse(line, BASE), Some(Tag::Run), Some(id));
        ui.running.push((id.to_string(), title.to_string()));
    });
}

/// Cambia la etiqueta de la herramienta a [OK] o [FALLÓ]. Devuelve false sin interfaz.
pub fn tool_end(id: &str, ok: bool) -> bool {
    if !on() {
        return false;
    }
    with(|ui| {
        if let Some(e) = ui.entry_mut(id) {
            e.tag = Some(if ok { Tag::Ok } else { Tag::Fail });
        }
        ui.ids.remove(id);
        ui.running.retain(|(r, _)| r != id);
        if ok {
            ui.ok += 1;
        } else {
            ui.bad += 1;
        }
        ui.dirty = true;
    });
    true
}

/// Empieza un turno: la ultima linea del registro muestra que hace el agente y cuanto lleva.
pub fn busy_start(label: &str, can_cancel: bool) {
    ESC.store(false, Ordering::SeqCst);
    with(|ui| {
        ui.busy = Some(Instant::now());
        ui.busy_stamp = stamp();
        ui.label = label.to_string();
        ui.can_cancel = can_cancel;
        ui.cancelling = false;
        ui.dirty = true;
    });
}

pub fn busy_end() {
    with(|ui| {
        ui.busy = None;
        ui.partial.clear();
        ui.thought.clear();
        ui.cancelling = false;
        let left: Vec<String> = ui.running.drain(..).map(|(id, _)| id).collect();
        for id in left {
            if let Some(e) = ui.entry_mut(&id) {
                e.tag = Some(Tag::Stop);
            }
            ui.ids.remove(&id);
        }
        ui.dirty = true;
    });
}

pub fn cancelling() {
    with(|ui| {
        ui.cancelling = true;
        ui.dirty = true;
    });
}

pub fn compacting() {
    with(|ui| {
        ui.label = "compactando contexto…".to_string();
        ui.can_cancel = false;
        ui.cancelling = false;
        ui.dirty = true;
    });
}

/// Caracteres que acaba de mandar el modelo: alimentan la grafica de actividad.
pub fn stream(n: usize) {
    if !on() {
        return;
    }
    with(|ui| {
        ui.bucket += n;
        ui.last_stream = Some(Instant::now());
    });
}

/// Texto del modelo que aun no termino su linea; se ve debajo del registro mientras llega.
pub fn partial(s: &str) {
    if !on() {
        return;
    }
    with(|ui| {
        if ui.partial != s {
            ui.partial = s.to_string();
            ui.dirty = true;
        }
    });
}

/// Comandos que van dirigidos a los subagentes y no al orquestador: se ejecutan al momento aunque
/// el turno este en curso. Devuelven el trabajo a hacer; el aviso se pinta al terminar, ya sin el
/// candado del estado (si se pintara dentro, el hilo del HUD se quedaria bloqueado).
fn urgent_command(text: &str) -> Option<Box<dyn FnOnce() -> String + Send>> {
    let t = text.trim();
    if let Some(rest) = t
        .strip_prefix("/msg ")
        .or_else(|| t.strip_prefix("/mensaje "))
    {
        let rest = rest.trim().to_string();
        return Some(Box::new(move || {
            let Some((to, msg)) = rest.split_once(' ') else {
                return "uso: /msg <id-del-agente|lider|todos> <texto>".to_string();
            };
            match crate::subagent::send_message(to, "lider", msg.trim()) {
                Ok(x) => format!("\u{2713} {x}"),
                Err(e) => format!("error: {e}"),
            }
        }));
    }
    for verb in ["/agents ", "/agentes "] {
        let Some(rest) = t.strip_prefix(verb) else {
            continue;
        };
        let rest = rest.trim();
        for stop in ["stop ", "parar ", "detener "] {
            let Some(id) = rest.strip_prefix(stop) else {
                continue;
            };
            let id = id.trim().to_string();
            return Some(Box::new(move || match crate::subagent::stop_now(&id) {
                Ok(x) => format!("\u{2713} {x}"),
                Err(e) => format!("error: {e}"),
            }));
        }
    }
    None
}

/// Detecta una orden directa del usuario para detener el turno actual. Solo se consulta cuando el
/// orquestador está ocupado; en reposo, palabras como "cancelar" siguen siendo una instrucción
/// normal para el modelo.
fn cancel_request(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    if t.is_empty()
        || t.starts_with("no cancel")
        || t.starts_with("no deteng")
        || t.starts_with("no pares")
    {
        return false;
    }
    [
        "cancela",
        "cancelá",
        "cancelar",
        "detén",
        "deten ",
        "detener",
        "interrumpe",
        "interrumpí",
        "interrumpir",
        "para el ",
        "pará el ",
        "stop",
        "abort",
        "halt",
    ]
    .iter()
    .any(|verb| t.contains(verb))
}

/// Cola de mensajes que el usuario escribe mientras el orquestador trabaja: se entregan en cuanto
/// el turno en curso termina, para que hable con el sin esperar a que acabe la tarea entera.
static QUEUE: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub fn push_queued(text: &str) -> usize {
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= 20 {
        q.pop_front();
    }
    q.push_back(text.trim().to_string());
    let n = q.len();
    with(|ui| {
        ui.queued = n;
        ui.dirty = true;
    });
    n
}

pub fn take_queued() -> Option<String> {
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let t = q.pop_front();
    if t.is_some() {
        let n = q.len();
        with(|ui| {
            ui.queued = n;
            ui.dirty = true;
        });
    }
    t
}

fn queued_len() -> usize {
    QUEUE.lock().map(|q| q.len()).unwrap_or(0)
}

/// Razonamiento en vivo del modelo. Va aparte del registro: no lo ensucia ni se mezcla con las
/// herramientas, y se borra al terminar el turno.
pub fn reasoning(s: &str) {
    if !on() {
        return;
    }
    with(|ui| {
        let s = s.trim_end();
        if ui.thought != s {
            ui.thought = s.to_string();
            ui.dirty = true;
        }
    });
}

/// Ultima actividad de un subagente (una linea): el panel de agentes la muestra en su fila en vez
/// de volcar toda su salida en el registro del orquestador.
pub fn sub_activity(label: &str, line: &str) {
    if !on() {
        return;
    }
    let plain: String = parse(line, BASE).into_iter().map(|(c, _)| c).collect();
    let plain = plain.trim().to_string();
    if plain.is_empty() {
        return;
    }
    let plain: String = plain.chars().take(120).collect();
    with(|ui| {
        let slot = ui.sub_act.entry(label.to_string()).or_default();
        if *slot != plain {
            *slot = plain;
            ui.dirty = true;
        }
    });
}

pub fn clear() {
    with(|ui| {
        ui.entries.clear();
        ui.ids.clear();
        ui.scroll = 0;
        ui.dirty = true;
    });
}

/// Repite en el registro lo que escribio el usuario: [TAREA] para mensajes, [COMANDO] para /comandos.
pub fn echo(input: &str) {
    if !on() {
        return;
    }
    let cmd = input.starts_with('/');
    with(|ui| {
        if !ui.entries.is_empty() {
            ui.push(Vec::new(), None, None);
        }
        let tag = if cmd { "[COMANDO]" } else { "[TAREA]" };
        let pre = stamp();
        let pad = 2 + pre.chars().count() + 1 + tag.chars().count() + 1;
        for (i, l) in input.lines().enumerate() {
            let mut c: Row = Vec::new();
            if i == 0 {
                seg(&mut c, "  ", BASE);
                seg(&mut c, &pre, st(DIM));
                seg(&mut c, " ", BASE);
                seg(&mut c, tag, stb(HI));
                seg(&mut c, " ", BASE);
            } else {
                seg(&mut c, &" ".repeat(pad), BASE);
            }
            seg(&mut c, l, stb(HI));
            ui.push(c, None, None);
        }
        if !cmd {
            ui.task = input.lines().next().unwrap_or("").to_string();
        }
    });
}

/// Mensaje del propio CLI con marca de tiempo: [SISTEMA] ...
pub fn system(msg: &str) {
    if !on() {
        return;
    }
    with(|ui| ui.system(msg));
}

pub fn connected() {
    with(|ui| {
        ui.connected = true;
        ui.dirty = true;
    });
}

/// Ancho util del registro, para que view.rs recorte los diffs y salidas a la ventana.
pub fn width() -> usize {
    with(|ui| ui.log_w).filter(|w| *w > 0).unwrap_or_else(|| {
        terminal::size()
            .map(|(w, _)| w as usize)
            .unwrap_or(80)
            .saturating_sub(6)
    })
}

/// Esc (o Ctrl+C) durante un turno. Se consume al leerlo.
pub fn take_esc() -> bool {
    ESC.swap(false, Ordering::SeqCst)
}

/// "[hh:mm:ss.mmm]" en hora local.
pub fn stamp() -> String {
    let (h, m, s, ms) = sys::clock();
    format!("[{h:02}:{m:02}:{s:02}.{ms:03}]")
}

/// Espera a que el usuario envie un mensaje. None si quiere salir.
pub fn read_line(history: &mut Vec<String>) -> Option<String> {
    // Un mensaje escrito mientras el orquestador trabajaba tiene prioridad: se entrega primero.
    if let Some(t) = take_queued() {
        history.push(t.clone());
        return Some(t);
    }
    crate::clipboard::clear();
    let (tx, rx) = mpsc::channel();
    with(|ui| {
        ui.want_line = Some(tx);
        ui.hidx = None;
        ui.dirty = true;
    })?;
    // Mientras el usuario no escribe se vigila si un subagente de segundo plano dejo un resultado
    // o un mensaje para el lider: se devuelve WAKE y el bucle principal se lo entrega al modelo.
    let r = loop {
        match rx.recv_timeout(Duration::from_millis(700)) {
            Ok(v) => break v,
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if queued_len() > 0 {
                    let taken = with(|ui| {
                        let free = ui.buf.is_empty() && ui.pick.is_none() && ui.ask.is_none();
                        if free {
                            ui.want_line = None;
                        }
                        free
                    });
                    if taken == Some(true) {
                        if let Some(t) = take_queued() {
                            history.push(t.clone());
                            return Some(t);
                        }
                    }
                }
                if !crate::subagent::has_pending() {
                    continue;
                }
                let taken = with(|ui| {
                    let free = ui.buf.is_empty()
                        && ui.pick.is_none()
                        && ui.ask.is_none()
                        && ui.sub_view.is_none();
                    if free {
                        ui.want_line = None;
                    }
                    free
                });
                if taken == Some(true) {
                    return Some(WAKE.to_string());
                }
            }
        }
    };
    if let Some(t) = &r {
        history.push(t.clone());
    }
    r
}

/// Lo que devuelve read_line cuando no hay texto del usuario sino trabajo de fondo que entregar.
pub const WAKE: &str = "\u{1}real-bg";

/// Lista centrada para elegir con flechas. Devuelve el indice o None con Esc.
pub fn pick(title: &str, items: &[String], current: usize) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let current = current.min(items.len() - 1);
    with(|ui| {
        ui.pick = Some(Pick {
            title: title.to_string(),
            items: items.to_vec(),
            current,
            sel: current,
            tx,
        });
        ui.dirty = true;
    })?;
    rx.recv().ok().flatten()
}

/// Ventana de permiso: devuelve 's' (una vez), 't' (siempre) o 'n' (no).
pub fn ask(title: &str, detail: &[String]) -> char {
    let (tx, rx) = mpsc::channel();
    let detail: Vec<Row> = detail.iter().map(|d| parse(d.trim_start(), BASE)).collect();
    if with(|ui| {
        ui.ask = Some(Ask {
            title: title.to_string(),
            detail,
            tx,
        });
        ui.dirty = true;
    })
    .is_none()
    {
        return 'n';
    }
    rx.recv().unwrap_or('n')
}

// ---------- texto con estilo ----------

fn ansi16(n: u16) -> Rgb {
    const T: [Rgb; 16] = [
        Rgb(20, 18, 10),
        Rgb(255, 102, 76),
        Rgb(140, 214, 98),
        Rgb(255, 204, 64),
        Rgb(120, 160, 220),
        Rgb(214, 140, 200),
        Rgb(110, 200, 200),
        Rgb(220, 205, 170),
        Rgb(120, 108, 70),
        Rgb(255, 130, 110),
        Rgb(170, 230, 130),
        Rgb(255, 224, 128),
        Rgb(150, 185, 240),
        Rgb(235, 165, 220),
        Rgb(140, 225, 225),
        Rgb(255, 244, 214),
    ];
    T[(n as usize).min(15)]
}

fn x256(n: u16) -> Rgb {
    let n = n.min(255) as usize;
    if n < 16 {
        return ansi16(n as u16);
    }
    if n < 232 {
        let l = [0u8, 95, 135, 175, 215, 255];
        let k = n - 16;
        return Rgb(l[k / 36], l[(k / 6) % 6], l[k % 6]);
    }
    let v = (8 + 10 * (n - 232)) as u8;
    Rgb(v, v, v)
}

fn sgr(s: &mut Style, params: &str, base: Style) {
    let v: Vec<u16> = if params.is_empty() {
        vec![0]
    } else {
        params
            .split([';', ':'])
            .map(|x| x.parse().unwrap_or(0))
            .collect()
    };
    let mut i = 0;
    while i < v.len() {
        match v[i] {
            0 => *s = base,
            1 => s.bold = true,
            22 => s.bold = false,
            39 => s.fg = base.fg,
            49 => s.bg = base.bg,
            n @ 30..=37 => s.fg = ansi16(n - 30),
            n @ 90..=97 => s.fg = ansi16(n - 90 + 8),
            n @ 40..=47 => s.bg = Some(ansi16(n - 40)),
            n @ 100..=107 => s.bg = Some(ansi16(n - 100 + 8)),
            n @ (38 | 48) => {
                let col = match v.get(i + 1) {
                    Some(5) => {
                        let c = v.get(i + 2).map(|k| x256(*k));
                        i += 2;
                        c
                    }
                    Some(2) => {
                        let c = match (v.get(i + 2), v.get(i + 3), v.get(i + 4)) {
                            (Some(r), Some(g), Some(b)) => Some(Rgb(*r as u8, *g as u8, *b as u8)),
                            _ => None,
                        };
                        i += 4;
                        c
                    }
                    _ => None,
                };
                if let Some(c) = col {
                    if n == 38 {
                        s.fg = c;
                    } else {
                        s.bg = Some(c);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Convierte texto con secuencias ANSI de color en celdas con estilo. Ignora el resto de secuencias.
fn parse(s: &str, base: Style) -> Row {
    let mut out: Row = Vec::with_capacity(s.len());
    let mut cur = base;
    let mut col = 0usize;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            match it.peek() {
                Some('[') => {
                    it.next();
                    let mut params = String::new();
                    let mut fin = None;
                    for d in it.by_ref() {
                        if ('\x40'..='\x7e').contains(&d) {
                            fin = Some(d);
                            break;
                        }
                        params.push(d);
                    }
                    if fin == Some('m') {
                        sgr(&mut cur, &params, base);
                    }
                }
                Some(']') => {
                    it.next();
                    while let Some(d) = it.next() {
                        if d == '\x07' {
                            break;
                        }
                        if d == '\x1b' {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {
                    it.next();
                }
            }
            continue;
        }
        if c == '\t' {
            let n = 4 - col % 4;
            for _ in 0..n {
                out.push((' ', cur));
            }
            col += n;
            continue;
        }
        if c.is_control() {
            continue;
        }
        col += cw(c);
        out.push((c, cur));
    }
    out
}

/// Columnas que ocupa un caracter en la terminal: 0 para marcas combinantes, 2 para CJK y emoji.
fn cw(c: char) -> usize {
    let u = c as u32;
    if u == 0
        || (0x300..=0x36F).contains(&u)
        || (0x200B..=0x200F).contains(&u)
        || (0x20D0..=0x20FF).contains(&u)
        || (0xFE00..=0xFE0F).contains(&u)
    {
        return 0;
    }
    let wide = (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0x303E).contains(&u)
        || (0x3041..=0x33FF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x4E00..=0x9FFF).contains(&u)
        || (0xA000..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1F64F).contains(&u)
        || (0x1F680..=0x1F6FF).contains(&u)
        || (0x1F900..=0x1FAFF).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u)
        || matches!(u, 0x231A | 0x231B | 0x23F3 | 0x2614 | 0x2615 | 0x26A1 | 0x26D4 | 0x2705 | 0x2728 | 0x274C | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x2B50 | 0x2B55);
    if wide {
        2
    } else {
        1
    }
}

fn width_of(s: &str) -> usize {
    s.chars().map(cw).sum()
}

/// Corta a n columnas con "…" al final.
fn fit(s: &str, n: usize) -> String {
    if width_of(s) <= n {
        return s.to_string();
    }
    let mut o = String::new();
    let mut w = 0;
    for c in s.chars() {
        let k = cw(c);
        if w + k + 1 > n {
            break;
        }
        o.push(c);
        w += k;
    }
    o.push('\u{2026}');
    o
}

/// Corta por la izquierda: "…\\Nueva carpeta". Sirve para rutas.
fn fit_left(s: &str, n: usize) -> String {
    if width_of(s) <= n || n == 0 {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut w = 1;
    let mut start = chars.len();
    while start > 0 && w + cw(chars[start - 1]) <= n {
        start -= 1;
        w += cw(chars[start]);
    }
    let mut o = String::from('\u{2026}');
    o.extend(&chars[start..]);
    o
}

/// Parte una linea en filas de w columnas. Corta por espacios cuando puede y las filas siguientes
/// conservan la sangria de la primera, asi las listas y las salidas siguen alineadas.
fn wrap(cells: &[(char, Style)], w: usize) -> Vec<Row> {
    let w = w.max(4);
    // Los espacios del final solo rellenan (el fondo de los diffs): si la linea no cabe, sobran y
    // no deben abrir una fila vacia.
    let total: usize = cells.iter().map(|(c, _)| cw(*c)).sum();
    let cells = if total > w {
        &cells[..cells.len() - cells.iter().rev().take_while(|(c, _)| *c == ' ').count()]
    } else {
        cells
    };
    let lead = cells.iter().take_while(|(c, _)| *c == ' ').count();
    let indent = if lead * 3 > w { 0 } else { lead };
    let mut rows: Vec<Row> = Vec::new();
    let mut cur: Row = Vec::with_capacity(w);
    let mut col = 0usize;
    for &(c, s) in cells {
        let n = cw(c);
        if col + n > w && !cur.is_empty() {
            let mut carry: Row = Vec::new();
            if c != ' ' {
                if let Some(p) = cur.iter().rposition(|(ch, _)| *ch == ' ') {
                    let tail: usize = cur[p + 1..].iter().map(|(ch, _)| cw(*ch)).sum();
                    if p >= indent.max(1) && tail * 3 < w && indent + tail + n <= w {
                        carry = cur.split_off(p + 1);
                    }
                }
            }
            while cur.len() > indent && cur.last().is_some_and(|(ch, _)| *ch == ' ') {
                cur.pop();
            }
            rows.push(std::mem::take(&mut cur));
            cur.extend(std::iter::repeat((' ', BASE)).take(indent));
            col = indent;
            for x in carry {
                col += cw(x.0);
                cur.push(x);
            }
            if c == ' ' {
                continue;
            }
        }
        cur.push((c, s));
        col += n;
    }
    rows.push(cur);
    rows
}

// ---------- rejilla de celdas ----------

#[derive(Clone, Copy, PartialEq, Debug)]
struct Cell {
    ch: char,
    st: Style,
}

// Segunda columna de un caracter ancho: no se escribe al serializar.
const CONT: char = '\0';

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

struct Grid {
    w: usize,
    h: usize,
    c: Vec<Cell>,
}

impl Grid {
    fn new(w: usize, h: usize) -> Grid {
        Grid {
            w,
            h,
            c: vec![Cell { ch: ' ', st: BASE }; w * h],
        }
    }

    fn put(&mut self, x: usize, y: usize, ch: char, s: Style) -> usize {
        if x >= self.w || y >= self.h {
            return 0;
        }
        let n = cw(ch);
        if n == 0 {
            return 0;
        }
        let i = y * self.w + x;
        if self.c[i].ch == CONT && x > 0 {
            self.c[i - 1].ch = ' ';
        }
        if n == 2 && x + 1 >= self.w {
            self.c[i] = Cell { ch: ' ', st: s };
            return 1;
        }
        let next = if n == 2 { x + 2 } else { x + 1 };
        if next < self.w && self.c[y * self.w + next].ch == CONT {
            self.c[y * self.w + next].ch = ' ';
        }
        self.c[i] = Cell { ch, st: s };
        if n == 2 {
            self.c[i + 1] = Cell { ch: CONT, st: s };
        }
        n
    }

    fn text(&mut self, x: usize, y: usize, s: &str, style: Style, max: usize) -> usize {
        let mut col = 0;
        for ch in s.chars() {
            let n = cw(ch);
            if n == 0 {
                continue;
            }
            if col + n > max {
                break;
            }
            col += self.put(x + col, y, ch, style).max(n);
        }
        col
    }

    fn cells(&mut self, x: usize, y: usize, row: &[(char, Style)], max: usize) -> usize {
        let mut col = 0;
        for &(ch, s) in row {
            let n = cw(ch);
            if n == 0 {
                continue;
            }
            if col + n > max {
                break;
            }
            col += self.put(x + col, y, ch, s).max(n);
        }
        col
    }

    fn fill(&mut self, r: Rect, s: Style) {
        for y in r.y..(r.y + r.h).min(self.h) {
            for x in r.x..(r.x + r.w).min(self.w) {
                self.put(x, y, ' ', s);
            }
        }
    }

    /// Fila con secuencias ANSI de color verdadero, lista para escribir.
    fn row_ansi(&self, y: usize) -> String {
        let bg_row = if y % 2 == 0 { BG } else { BG2 };
        let mut s = String::with_capacity(self.w * 6);
        let mut last: Option<(Rgb, Rgb, bool)> = None;
        for x in 0..self.w {
            let c = self.c[y * self.w + x];
            if c.ch == CONT {
                continue;
            }
            let key = (c.st.fg, c.st.bg.unwrap_or(bg_row), c.st.bold);
            if last != Some(key) {
                let (f, b, bold) = key;
                let _ = write!(
                    s,
                    "\x1b[{};38;2;{};{};{};48;2;{};{};{}m",
                    if bold { "0;1" } else { "0" },
                    f.0,
                    f.1,
                    f.2,
                    b.0,
                    b.1,
                    b.2
                );
                last = Some(key);
            }
            s.push(c.ch);
        }
        s.push_str("\x1b[0m");
        s
    }

    #[cfg(test)]
    fn plain(&self, y: usize) -> String {
        (0..self.w)
            .map(|x| self.c[y * self.w + x].ch)
            .filter(|c| *c != CONT)
            .collect()
    }
}

// Esquinas sueltas, como los paneles de la referencia: solo marcan el borde.
fn bracket(g: &mut Grid, r: Rect, s: Style) {
    if r.w < 4 || r.h < 2 {
        return;
    }
    let arm = 2.min((r.w - 2) / 2);
    let (x0, x1, y0, y1) = (r.x, r.x + r.w - 1, r.y, r.y + r.h - 1);
    g.put(x0, y0, '╭', s);
    g.put(x1, y0, '╮', s);
    g.put(x0, y1, '╰', s);
    g.put(x1, y1, '╯', s);
    for i in 1..=arm {
        g.put(x0 + i, y0, '─', s);
        g.put(x1 - i, y0, '─', s);
        g.put(x0 + i, y1, '─', s);
        g.put(x1 - i, y1, '─', s);
    }
    if r.h >= 6 {
        g.put(x0, y0 + 1, '│', s);
        g.put(x1, y0 + 1, '│', s);
        g.put(x0, y1 - 1, '│', s);
        g.put(x1, y1 - 1, '│', s);
    }
}

fn frame_box(g: &mut Grid, r: Rect, s: Style, double: bool) {
    if r.w < 2 || r.h < 2 {
        return;
    }
    let (h, v, tl, tr, bl, br) = if double {
        ('═', '║', '╔', '╗', '╚', '╝')
    } else {
        ('─', '│', '╭', '╮', '╰', '╯')
    };
    let (x0, x1, y0, y1) = (r.x, r.x + r.w - 1, r.y, r.y + r.h - 1);
    for x in x0 + 1..x1 {
        g.put(x, y0, h, s);
        g.put(x, y1, h, s);
    }
    for y in y0 + 1..y1 {
        g.put(x0, y, v, s);
        g.put(x1, y, v, s);
    }
    g.put(x0, y0, tl, s);
    g.put(x1, y0, tr, s);
    g.put(x0, y1, bl, s);
    g.put(x1, y1, br, s);
}

/// Etiqueta a la izquierda y valor pegado a la derecha en la misma fila. Si no caben los dos, se
/// recorta el valor: la etiqueta dice que es el numero y no debe perderse.
fn lr(g: &mut Grid, x: usize, y: usize, w: usize, left: &str, ls: Style, right: &str, rs: Style) {
    let used = g.text(x, y, left, ls, w);
    let right = fit(right, w.saturating_sub(used + 1));
    let rw = width_of(&right);
    g.text(x + w - rw, y, &right, rs, rw);
}

/// El valor largo si cabe junto a la etiqueta; si no, el corto.
fn pick_fit(w: usize, left: &str, long: String, short: String) -> String {
    if width_of(left) + 1 + width_of(&long) <= w {
        long
    } else {
        short
    }
}

fn bar(g: &mut Grid, x: usize, y: usize, w: usize, frac: f32, mark: Option<f32>, color: Rgb) {
    if w < 3 {
        return;
    }
    let inner = w - 2;
    g.put(x, y, '▕', st(EDGE));
    g.put(x + w - 1, y, '▏', st(EDGE));
    let fill = (frac.clamp(0.0, 1.0) * inner as f32).round() as usize;
    for i in 0..inner {
        if i < fill {
            g.put(x + 1 + i, y, '█', st(color));
        } else {
            g.put(x + 1 + i, y, '░', st(FAINT));
        }
    }
    if let Some(m) = mark {
        let i = ((m.clamp(0.0, 1.0) * inner as f32) as usize).min(inner - 1);
        g.put(x + 1 + i, y, '┃', stb(WARN));
    }
}

/// Grafica de area con bloques de octavos; lo mas nuevo queda a la derecha. vals va de 0 a 1.
fn graph(g: &mut Grid, r: Rect, vals: &[f32]) {
    const B: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let n = vals.len();
    for col in 0..r.w {
        let v = if col + n >= r.w {
            Some(vals[n + col - r.w])
        } else {
            None
        };
        let eighths = v
            .map(|v| (v.clamp(0.0, 1.0) * (r.h * 8) as f32).round() as usize)
            .unwrap_or(0);
        for row in 0..r.h {
            let y = r.y + r.h - 1 - row;
            let x = r.x + col;
            let fill = eighths.saturating_sub(row * 8).min(8);
            if fill > 0 {
                let top = eighths <= (row + 1) * 8;
                g.put(x, y, B[fill], st(if top { HI } else { FG }));
            } else if row == 0 && v.is_some() {
                g.put(x, y, '▁', st(FAINT));
            } else if col % 4 == 0 && row % 2 == 1 {
                g.put(x, y, '·', st(FAINT));
            }
        }
    }
}

fn ktok(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

fn clock_hms(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

// ---------- logo ----------

// Letras de 5 pixeles de alto; se dibujan huecas, con el contorno en doble linea, como en la referencia.
const GLYPHS: [(char, [&str; 5]); 7] = [
    ('R', ["####", "#..#", "####", "#.##", "#..#"]),
    ('E', ["####", "#...", "###.", "#...", "####"]),
    ('A', ["####", "#..#", "####", "#..#", "#..#"]),
    ('L', ["#...", "#...", "#...", "#...", "####"]),
    ('C', ["####", "#...", "#...", "#...", "####"]),
    ('I', ["#", "#", "#", "#", "#"]),
    (' ', [".", ".", ".", ".", "."]),
];

/// Contorno de un mapa de pixeles: cada esquina entre pixeles recibe la pieza de doble linea que une
/// los bordes que la tocan, y entre esquinas va '═' si ese borde separa pixel lleno de vacio.
fn outline(rows: &[&str; 5]) -> Vec<String> {
    let h = rows.len() as i32;
    let w = rows[0].len() as i32;
    let f = |x: i32, y: i32| {
        x >= 0 && y >= 0 && x < w && y < h && rows[y as usize].as_bytes()[x as usize] == b'#'
    };
    let mut out = Vec::new();
    for y in 0..=h {
        let mut s = String::new();
        for x in 0..=w {
            let up = f(x - 1, y - 1) != f(x, y - 1);
            let dn = f(x - 1, y) != f(x, y);
            let lf = f(x - 1, y - 1) != f(x - 1, y);
            let rt = f(x, y - 1) != f(x, y);
            s.push(match (up, dn, lf, rt) {
                (false, false, true, true) => '═',
                (true, true, false, false) => '║',
                (false, true, false, true) => '╔',
                (false, true, true, false) => '╗',
                (true, false, false, true) => '╚',
                (true, false, true, false) => '╝',
                (true, true, true, true) => '╬',
                _ => ' ',
            });
            if x < w {
                s.push(if rt { '═' } else { ' ' });
            }
        }
        out.push(s);
    }
    out
}

fn logo() -> &'static [String] {
    static L: OnceLock<Vec<String>> = OnceLock::new();
    L.get_or_init(|| {
        let parts: Vec<Vec<String>> = "REAL CLI"
            .chars()
            .filter_map(|c| {
                GLYPHS
                    .iter()
                    .find(|(k, _)| *k == c)
                    .map(|(_, rows)| outline(rows))
            })
            .collect();
        (0..6)
            .map(|r| {
                parts
                    .iter()
                    .map(|p| p[r].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    })
}

/// Las 6 filas del logo "REAL CLI", para la cabecera de la interfaz en linea.
pub fn logo_lines() -> &'static [String] {
    logo()
}

// ---------- dibujo ----------

struct Layout {
    header: Option<Rect>,
    main: Rect,
    input: Rect,
    side: Option<Rect>,
    keys: Option<Rect>,
}

fn side_width(w: usize, panel: bool) -> usize {
    if panel && w >= 118 {
        (w * 26 / 100).clamp(32, 46)
    } else {
        0
    }
}

fn layout(w: usize, h: usize, panel: bool, input_rows: usize) -> Layout {
    let side_w = side_width(w, panel);
    let lw = if side_w > 0 { w - side_w - 1 } else { w };
    let foot = (input_rows.clamp(1, 6) + 3).min(h.saturating_sub(8)).max(3);
    let logo_w = width_of(&logo()[0]);
    let mut head = if h >= 30 && lw >= logo_w + 40 {
        8
    } else if h >= 18 {
        3
    } else {
        0
    };
    if h < head + foot + 6 {
        head = 0;
    }
    let mid = h.saturating_sub(head + foot);
    Layout {
        header: (head > 0).then_some(Rect {
            x: 0,
            y: 0,
            w: lw,
            h: head,
        }),
        main: Rect {
            x: 0,
            y: head,
            w: lw,
            h: mid,
        },
        input: Rect {
            x: 0,
            y: h - foot,
            w: lw,
            h: foot,
        },
        side: (side_w > 0).then_some(Rect {
            x: lw + 1,
            y: 0,
            w: side_w,
            h: h - foot,
        }),
        keys: (side_w > 0).then_some(Rect {
            x: lw + 1,
            y: h - foot,
            w: side_w,
            h: foot,
        }),
    }
}

/// Filas visuales del texto de la caja de entrada y la fila/columna del cursor.
fn input_rows(buf: &[char], cur: usize, tw: usize) -> (Vec<Vec<char>>, usize, usize) {
    let tw = tw.max(1);
    let mut rows: Vec<Vec<char>> = vec![Vec::new()];
    let mut col = 0usize;
    let (mut cr, mut cc) = (0usize, 0usize);
    for (i, &c) in buf.iter().enumerate() {
        if c == '\n' {
            if i == cur {
                cr = rows.len() - 1;
                cc = col;
            }
            rows.push(Vec::new());
            col = 0;
            continue;
        }
        let n = cw(c).max(1);
        if col + n > tw {
            rows.push(Vec::new());
            col = 0;
        }
        if i == cur {
            cr = rows.len() - 1;
            cc = col;
        }
        if let Some(r) = rows.last_mut() {
            r.push(c);
        }
        col += n;
    }
    if cur >= buf.len() {
        cr = rows.len() - 1;
        cc = col;
        if cc >= tw {
            rows.push(Vec::new());
            cr += 1;
            cc = 0;
        }
    }
    (rows, cr, cc)
}

const INTRO_SHADES: [Rgb; 6] = [
    Rgb(255, 232, 150),
    Rgb(255, 218, 110),
    Rgb(252, 204, 78),
    Rgb(244, 188, 58),
    Rgb(232, 170, 44),
    Rgb(218, 152, 34),
];

fn intro_bright(c: Rgb, d: i16) -> Rgb {
    let p = |v: u8| (v as i16 + d).clamp(0, 255) as u8;
    Rgb(p(c.0), p(c.1), p(c.2))
}

fn intro_lerp(a: Rgb, b: Rgb, f: f32) -> Rgb {
    let f = f.clamp(0.0, 1.0);
    let p = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * f) as u8;
    Rgb(p(a.0, b.0), p(a.1, b.1), p(a.2, b.2))
}

fn center_x(w: usize, content: usize) -> usize {
    w.saturating_sub(content.min(w)) / 2
}

/// Intro de arranque: el logo "REAL CLI" se revela de izquierda a derecha con el degradado
/// dorado de la cabecera, una banda de brillo lo cruza al terminar, y abajo aparecen la linea
/// de acento, el lema, la version y la pista para saltar. Cualquier tecla la salta; REAL_INTRO=0
/// la desactiva. Dura como mucho ~2,2 s.
fn draw_intro(g: &mut Grid, w: usize, h: usize, ui: &Ui) {
    let t = ui.started.elapsed().as_millis();
    let open_ms: u128 = 900;
    let logo_rows = logo();
    let logo_w = width_of(&logo_rows[0]);
    let y0 = (h.saturating_sub(12)) / 2 + usize::from(h >= 20);

    if logo_w + 4 <= w {
        // Reveal progresivo por columnas + banda de brillo una vez completo.
        let revealed = ((t.min(open_ms) as f64 / open_ms as f64) * logo_w as f64).ceil() as usize;
        let shimmer = if t > open_ms {
            Some(((t - open_ms) as f64 / 700.0) * (logo_w as f64 + 16.0) - 8.0)
        } else {
            None
        };
        let x0 = center_x(w, logo_w);
        for (row, line) in logo_rows.iter().enumerate() {
            let shade = INTRO_SHADES[row % INTRO_SHADES.len()];
            for (col, ch) in line.chars().enumerate() {
                if ch == ' ' || col >= revealed {
                    continue;
                }
                let style = match shimmer {
                    Some(sx) if (col as f64 - sx).abs() < 3.5 => stb(intro_bright(shade, 70)),
                    _ => stb(shade),
                };
                g.put(x0 + col, y0 + row, ch, style);
            }
        }
        // Linea de acento que crece desde el centro hacia los lados.
        let rule = logo_w.min(w.saturating_sub(4));
        let rule_on =
            ((t.saturating_sub(150)).min(800) as f64 / 800.0 * (rule as f64).ceil()).ceil() as usize;
        let rx0 = center_x(w, rule);
        let ry = y0 + 6;
        if ry < h {
            let half = rule / 2;
            for i in 0..rule_on.min(half + 1) {
                let c = intro_lerp(Rgb(218, 152, 34), Rgb(255, 232, 150), i as f32 / rule as f32);
                g.put(rx0 + half.saturating_sub(i), ry, '\u{2500}', st(c));
                g.put(rx0 + (half + i).min(rule.saturating_sub(1)), ry, '\u{2500}', st(c));
            }
        }
        // Lema, aparece tras el reveal.
        if t > 350 {
            let tag = "EL AGENTE DE C\u{d3}DIGO DE LA TERMINAL";
            let y = y0 + 8;
            if y < h {
                g.text(center_x(w, width_of(tag)), y, tag, stb(HI), w);
            }
        }
    } else {
        // Poco ancho: marca simple centrada.
        let tag = "REAL CLI";
        let y = y0 + 2;
        if y < h {
            g.text(center_x(w, width_of(tag)), y, tag, stb(HI), w);
        }
    }

    if t > 550 {
        let ver = format!(
            "v{} \u{b7} cliente ACP de {}",
            env!("CARGO_PKG_VERSION"),
            crate::ext::backend_name()
        );
        let y = y0 + 9;
        if y < h {
            g.text(center_x(w, width_of(&ver)), y, &ver, st(DIM), w);
        }
    }
    // Pista para saltar, parpadeando.
    if t > 800 && (t / 400) % 2 == 0 {
        let hint = "pulsa una tecla para saltar";
        let y = h.saturating_sub(2);
        g.text(center_x(w, width_of(hint)), y, hint, st(FAINT), w);
    }
}

fn frame(ui: &mut Ui, s: &Status, w: usize, h: usize, ms: u128) -> (Grid, Option<(usize, usize)>) {
    let mut g = Grid::new(w, h);
    if w < 40 || h < 12 {
        let msg = "REAL CLI: agranda la ventana";
        g.text(1, h / 2, msg, stb(HI), w.saturating_sub(2));
        return (g, None);
    }
    if !ui.intro_done && ui.started.elapsed() >= Duration::from_millis(2200) {
        ui.intro_done = true;
    }
    if !ui.intro_done {
        draw_intro(&mut g, w, h, ui);
        return (g, None);
    }
    let side_w = side_width(w, ui.panel);
    let lw = if side_w > 0 { w - side_w - 1 } else { w };
    let tw = lw.saturating_sub(4 + PROMPT.len());
    let (rows, _, _) = input_rows(&ui.buf, ui.cur, tw);
    let l = layout(w, h, ui.panel, rows.len());
    ui.clicks.clear();
    if let Some(r) = l.header {
        if r.h >= 8 {
            header_big(&mut g, r, ui, s);
        } else {
            header_small(&mut g, r, ui, s);
        }
    }
    draw_main(&mut g, l.main, ui, s, ms);
    let mut cursor = draw_input(&mut g, l.input, ui, l.keys.is_some(), ms);
    if let Some(r) = l.side {
        draw_side(&mut g, r, ui, s, ms);
    }
    if let Some(r) = l.keys {
        draw_keys(&mut g, r, ui);
    }
    let text: String = ui.buf.iter().collect();
    let sug = HOOKS.get().map(|k| (k.suggest)(&text)).unwrap_or_default();
    if !sug.is_empty() && ui.pick.is_none() && ui.ask.is_none() {
        draw_suggest(&mut g, l.main, &sug, ui.sel);
    }
    if let Some(p) = &ui.pick {
        draw_pick(&mut g, l.main, p);
        cursor = None;
    }
    if let Some(a) = &ui.ask {
        draw_ask(&mut g, l.main, a);
        cursor = None;
    }
    (g, cursor)
}

fn status_lines(ui: &Ui, s: &Status) -> Vec<(&'static str, String, Rgb)> {
    let system = if !ui.connected {
        ("CONECTANDO".to_string(), WARN)
    } else if let Some(t) = ui.busy {
        (format!("OCUPADO \u{00b7} {}s", t.elapsed().as_secs()), WARN)
    } else {
        ("ACTIVO".to_string(), HI)
    };
    let mut agent = if s.auto {
        "AUT\u{d3}NOMO [ON]".to_string()
    } else {
        "MANUAL [OFF]".to_string()
    };
    if s.review {
        agent.push_str(" \u{00b7} revisi\u{f3}n [ON]");
    }
    if !s.agent.is_empty() {
        agent.push_str(&format!(" \u{00b7} {}", s.agent));
    }
    if !s.team.is_empty() {
        agent.push_str(&format!(" \u{00b7} {}", s.team));
    }
    let mode = if s.yolo {
        format!("{} \u{00b7} YOLO", s.mode)
    } else {
        s.mode.to_string()
    };
    let mut model = if s.model.is_empty() {
        "--".to_string()
    } else {
        s.model.clone()
    };
    if !s.effort.is_empty() {
        model.push_str(&format!(" \u{00b7} pensar {}", s.effort));
    }
    let (hh, mm, ss, _) = sys::clock();
    let up = format!(
        "{} \u{00b7} {hh:02}:{mm:02}:{ss:02}",
        clock_hms(ui.started.elapsed().as_secs())
    );
    vec![
        ("SISTEMA: ", system.0, system.1),
        ("AGENTE: ", agent, if s.auto { HI } else { DIM }),
        ("MODO: ", mode, if s.yolo { WARN } else { HI }),
        ("MODELO: ", model, HI),
        ("TIEMPO ACTIVO: ", up, HI),
        ("DIR: ", ui.cwd.clone(), FG),
    ]
}

fn header_big(g: &mut Grid, r: Rect, ui: &Ui, s: &Status) {
    bracket(g, r, st(EDGE));
    let shades = [
        Rgb(255, 232, 150),
        Rgb(255, 218, 110),
        Rgb(252, 204, 78),
        Rgb(244, 188, 58),
        Rgb(232, 170, 44),
        Rgb(218, 152, 34),
    ];
    let logo = logo();
    let lw = width_of(&logo[0]);
    for (i, line) in logo.iter().enumerate() {
        g.text(
            r.x + 3,
            r.y + 1 + i,
            line,
            stb(shades[i % shades.len()]),
            r.w.saturating_sub(5),
        );
    }
    let sx = r.x + 3 + lw + 5;
    let sep = r.x + 3 + lw + 2;
    for y in r.y + 1..r.y + r.h.saturating_sub(1) {
        g.put(sep, y, '\u{2502}', st(Rgb(48, 42, 22)));
    }
    let sw = (r.x + r.w).saturating_sub(sx + 2);
    for (i, (label, value, color)) in status_lines(ui, s).into_iter().enumerate() {
        let y = r.y + 1 + i;
        let used = g.text(sx, y, label, st(FG), sw);
        let value = if label == "DIR: " {
            fit_left(&value, sw.saturating_sub(used))
        } else {
            fit(&value, sw.saturating_sub(used))
        };
        g.text(sx + used, y, &value, stb(color), sw.saturating_sub(used));
    }
}

fn header_small(g: &mut Grid, r: Rect, ui: &Ui, s: &Status) {
    bracket(g, r, st(EDGE));
    let y = r.y + r.h / 2;
    let iw = r.w.saturating_sub(6);
    let x = r.x + 3;
    let used = g.text(x, y, "REAL CLI", stb(HI), iw);
    let lines = status_lines(ui, s);
    let summary = format!(
        "  \u{258c} {} \u{00b7} {} \u{00b7} {} \u{00b7} {}",
        lines[0].1,
        lines[2].1,
        if s.auto { "AUT\u{d3}NOMO ON" } else { "MANUAL" },
        lines[3].1
    );
    g.text(
        x + used,
        y,
        &fit(&summary, iw.saturating_sub(used)),
        st(FG),
        iw.saturating_sub(used),
    );
}

fn tag_text(t: Tag, ms: u128) -> (String, Rgb) {
    match t {
        Tag::Run => (
            format!("[EN CURSO {}]", SPIN[(ms / 80) as usize % SPIN.len()]),
            WARN,
        ),
        Tag::Ok => ("[OK]".to_string(), OK),
        Tag::Fail => ("[FALL\u{d3}]".to_string(), BAD),
        Tag::Stop => ("[DETENIDO]".to_string(), DIM),
    }
}

fn scanner(ms: u128, w: usize) -> Row {
    let span = w.saturating_sub(4).max(1);
    let period = 2 * span;
    let p = (ms / 70) as usize % period;
    let pos = if p < span { p } else { period - p };
    (0..w)
        .map(|i| {
            if i >= pos && i < pos + 4 {
                ('█', st(HI))
            } else {
                ('░', st(FAINT))
            }
        })
        .collect()
}

/// Cuantas lineas de razonamiento se ven a la vez debajo del registro.
const REASON_ROWS: usize = 6;

/// El razonamiento del modelo como bloque propio: barra a la izquierda, varias lineas envueltas y
/// solo las ultimas, para que se lea como piensa en vez de una linea larga que se corta sola.
fn reasoning_rows(text: &str, w: usize) -> Vec<Row> {
    let iw = w.saturating_sub(4).max(12);
    let mut inner: Vec<Row> = Vec::new();
    for l in text.lines() {
        let l = l.trim_end();
        if l.trim().is_empty() {
            continue;
        }
        inner.extend(wrap(&parse(l, st(DIM)), iw));
    }
    if inner.len() > REASON_ROWS {
        inner = inner.split_off(inner.len() - REASON_ROWS);
    }
    let mut out: Vec<Row> = Vec::with_capacity(inner.len() + 1);
    let mut head: Row = Vec::new();
    seg(&mut head, "  ", BASE);
    seg(&mut head, "\u{256d}\u{2500} razonando ", st(FAINT));
    let used = 13usize;
    seg(
        &mut head,
        &"\u{2500}".repeat(w.saturating_sub(used + 2)),
        st(Rgb(48, 42, 22)),
    );
    out.push(head);
    for r in inner {
        let mut c: Row = Vec::new();
        seg(&mut c, "  ", BASE);
        seg(&mut c, "\u{2502} ", st(Rgb(78, 66, 34)));
        c.extend(r);
        out.push(c);
    }
    out
}

/// Filas que no estan en el registro: el razonamiento, el texto que va llegando y la linea de
/// "trabajando".
fn live_rows(ui: &Ui, w: usize, ms: u128) -> Vec<Row> {
    let mut out = Vec::new();
    if !ui.thought.trim().is_empty() {
        out.extend(reasoning_rows(&ui.thought, w));
    } else if !ui.partial.is_empty() {
        out.extend(wrap(&parse(&ui.partial, BASE), w));
    }
    let Some(t0) = ui.busy else { return out };
    let streaming = ui
        .last_stream
        .is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
    let (tag, color, label) = if ui.cancelling {
        (
            "[CANCELANDO]",
            BAD,
            format!("esperando a {}\u{2026}", crate::ext::backend_name()),
        )
    } else if let Some((_, t)) = ui.running.last() {
        ("[EJECUTANDO]", WARN, t.clone())
    } else if streaming {
        ("[RESPONDIENDO]", HI, "escribiendo\u{2026}".to_string())
    } else {
        ("[RAZONANDO]", HI, ui.label.clone())
    };
    let mut c: Row = Vec::new();
    seg(&mut c, "  ", BASE);
    seg(&mut c, &ui.busy_stamp, st(DIM));
    seg(&mut c, " ", BASE);
    seg(
        &mut c,
        &SPIN[(ms / 80) as usize % SPIN.len()].to_string(),
        stb(WARN),
    );
    seg(&mut c, " ", BASE);
    seg(&mut c, tag, stb(color));
    seg(&mut c, " ", BASE);
    let tail = format!(
        " {}s{}",
        t0.elapsed().as_secs(),
        if ui.can_cancel {
            " \u{00b7} esc cancela"
        } else {
            ""
        }
    );
    let room = w.saturating_sub(
        width_of(&c.iter().map(|x| x.0).collect::<String>()) + 18 + width_of(&tail),
    );
    seg(&mut c, &fit(&label, room.max(8)), st(FG));
    seg(&mut c, "  [", st(DIM));
    c.extend(scanner(ms, 14));
    seg(&mut c, "]", st(DIM));
    seg(&mut c, &tail, st(DIM));
    out.push(c);
    out
}

/// Filas del registro que caben en la ventana segun el desplazamiento, y el total de filas.
fn viewport(ui: &mut Ui, w: usize, h: usize, tail: &[Row]) -> (Vec<(Row, Option<Tag>)>, usize) {
    for e in ui.entries.iter_mut() {
        e.ensure(w);
    }
    let total_log: usize = ui.entries.iter().map(|e| e.rows.len()).sum();
    let total = total_log + tail.len();
    let max_scroll = total.saturating_sub(h);
    ui.scroll = ui.scroll.min(max_scroll);
    let end = total - ui.scroll;
    let start = end.saturating_sub(h);
    let mut out = Vec::with_capacity(h);
    let mut idx = 0usize;
    for e in &ui.entries {
        let n = e.rows.len();
        if idx + n <= start {
            idx += n;
            continue;
        }
        if idx >= end {
            break;
        }
        for (k, row) in e.rows.iter().enumerate() {
            let i = idx + k;
            if i >= start && i < end {
                out.push((row.clone(), if k == 0 { e.tag } else { None }));
            }
        }
        idx += n;
    }
    for (k, row) in tail.iter().enumerate() {
        let i = total_log + k;
        if i >= start && i < end {
            out.push((row.clone(), None));
        }
    }
    (out, total)
}

fn scrollbar(g: &mut Grid, x: usize, y: usize, h: usize, total: usize, view: usize, scroll: usize) {
    if h < 3 {
        return;
    }
    g.put(x, y, '▲', st(DIM));
    g.put(x, y + h - 1, '▼', st(DIM));
    let track = h - 2;
    for i in 0..track {
        g.put(x, y + 1 + i, '│', st(FAINT));
    }
    if total <= view {
        for i in 0..track {
            g.put(x, y + 1 + i, '█', st(FAINT));
        }
        return;
    }
    let thumb = (track * view / total).clamp(1, track);
    let first = total - view - scroll.min(total - view);
    let pos = (track - thumb) * first / (total - view);
    for i in 0..thumb {
        g.put(x, y + 1 + pos + i, '█', st(EDGE));
    }
}

/// Cinta de espera: una curva fina de doble seno, con una cresta brillante que viaja,
/// anti-alias de dos filas y baja amplitud: un trazo que fluye en vez de unas columnas de bloques.
fn idle_wave(g: &mut Grid, r: Rect, ms: u128) {
    if r.w < 10 || r.h < 2 {
        return;
    }
    if r.h >= 4 {
        let cap = "en espera";
        g.text(
            r.x + r.w.saturating_sub(width_of(cap)) / 2,
            r.y,
            cap,
            st(FAINT),
            r.w,
        );
    }
    let top = if r.h >= 4 { r.y + 1 } else { r.y };
    let rows = (r.y + r.h - top).max(1) as f64;
    let mid = top as f64 + rows / 2.0;
    let amp = (rows / 2.0 - 0.6).clamp(0.8, 3.0);
    let t = ms as f64 / 1600.0;
    // Cresta de brillo que atraviesa la cinta despacio.
    let cx = ((ms as f64 / 28.0) % (r.w as f64 + 80.0)) - 40.0;
    for x in 0..r.w {
        let fx = x as f64 * 0.30;
        let v = (fx - t).sin() * 0.62 + (fx * 0.45 + t * 0.6).sin() * 0.38;
        let y = mid - v * amp;
        let yi = y.floor() as isize;
        let frac = (y - yi as f64) as f32;
        let d = x as f64 - cx;
        let glow = (-d * d / 160.0).exp() as f32;
        let base = intro_lerp(FAINT, FG, 0.25 + 0.55 * glow);
        let hi = intro_lerp(FG, HI, glow);
        // Fila principal (punto grueso) y fila vecina (punto fino) para suavizar la curva.
        if (yi as usize) >= top && (yi as usize) < r.y + r.h {
            g.put(r.x + x, yi as usize, '\u{2219}', st(hi));
        }
        let near_y = if frac > 0.5 { yi + 1 } else { yi - 1 };
        if (near_y as usize) >= top && (near_y as usize) < r.y + r.h {
            g.put(r.x + x, near_y as usize, '\u{00b7}', st(base));
        }
    }
    // Linea base apenas visible: da profundidad sin ruido.
    if rows >= 5.0 {
        let y = (mid + amp + 1.2).round() as usize;
        if y < r.y + r.h {
            for x in 0..r.w {
                g.put(r.x + x, y, '\u{00b7}', st(Rgb(40, 35, 18)));
            }
        }
    }
}

fn draw_main(g: &mut Grid, r: Rect, ui: &mut Ui, s: &Status, ms: u128) {
    if r.h < 4 || r.w < 16 {
        return;
    }
    let tb = on_bg(HI, BAR, true);
    for x in r.x..r.x + r.w {
        g.put(x, r.y, ' ', tb);
    }
    g.put(r.x, r.y, '╭', on_bg(EDGE, BAR, false));
    g.put(r.x + r.w - 1, r.y, '╮', on_bg(EDGE, BAR, false));
    let buttons = "\u{2500}  \u{25a1}  \u{00d7}";
    let bw = width_of(buttons);
    let mut title = String::from(" \u{258c} REGISTRO");
    if !s.agent.is_empty() {
        title.push_str(&format!(" \u{00b7} {}", s.agent));
    }
    if !ui.task.is_empty() {
        title.push_str(&format!(" \u{00b7} {}", ui.task));
    }
    let mut right = if ui.scroll > 0 {
        format!("\u{2191} {} l\u{ed}neas \u{00b7} esc vuelve  ", ui.scroll)
    } else {
        String::new()
    };
    if let Some(id) = ui.sub_view.clone() {
        title = format!(" \u{258c} chat \u{00b7} {id}");
        right = "esc vuelve · Enter envía ".to_string();
    }
    if width_of(&right) + bw + 20 > r.w {
        right.clear();
    }
    let rw = width_of(&right);
    let room = r.w.saturating_sub(bw + 4 + rw);
    g.text(r.x + 1, r.y, &fit(&title, room), tb, room);
    let bx = (r.x + r.w).saturating_sub(2 + bw);
    g.text(
        bx.saturating_sub(rw),
        r.y,
        &right,
        on_bg(WARN, BAR, true),
        rw,
    );
    g.text(bx, r.y, buttons, on_bg(FG, BAR, false), bw);
    for y in r.y + 1..r.y + r.h - 1 {
        g.put(r.x, y, '│', st(EDGE));
        g.put(r.x + r.w - 1, y, '│', st(EDGE));
    }
    let yb = r.y + r.h - 1;
    g.put(r.x, yb, '└', st(EDGE));
    g.put(r.x + r.w - 1, yb, '┘', st(EDGE));
    for x in r.x + 1..r.x + r.w - 1 {
        g.put(x, yb, '─', st(EDGE));
    }
    let cx = r.x + 2;
    let cwid = r.w.saturating_sub(5);
    let ch = r.h - 2;
    if let Some(id) = ui.sub_view.clone() {
        // Registrar el click de "volver" en la barra de titulo: cierra la vista del chat.
        ui.clicks.push((
            Rect {
                x: bx.saturating_sub(rw),
                y: r.y,
                w: rw,
                h: 1,
            },
            id.clone(),
        ));
        draw_sub_chat(
            g,
            Rect {
                x: cx,
                y: r.y + 1,
                w: cwid,
                h: ch,
            },
            ui,
            &id,
            r.x + r.w - 2,
        );
        return;
    }
    ui.log_w = cwid;
    ui.log_h = ch;
    let tail = live_rows(ui, cwid, ms);
    let (rows, total) = viewport(ui, cwid, ch, &tail);
    for (i, (row, tag)) in rows.iter().enumerate() {
        let y = r.y + 1 + i;
        g.cells(cx, y, row, cwid);
        if let Some(t) = tag {
            let (txt, color) = tag_text(*t, ms);
            let tw = width_of(&txt);
            g.text(cx + cwid - tw, y, &txt, stb(color), tw);
        }
    }
    scrollbar(g, r.x + r.w - 2, r.y + 1, ch, total, ch, ui.scroll);
}

/// Vista del chat de un subagente: muestra su transcripcion completa (tarea, herramientas,
/// respuesta) leyendo su fichero de chat. Con texto en el buffer, Enter se lo envia al agente;
/// Esc (o 'q' con el buffer vacio) o pulsar "volver" cierran la vista.
fn draw_sub_chat(g: &mut Grid, r: Rect, ui: &mut Ui, id: &str, sbx: usize) {
    let fresh = ui
        .sub_text
        .as_ref()
        .filter(|(t, _)| t.elapsed() < Duration::from_millis(400))
        .map(|(_, s)| s.clone());
    let text = fresh.unwrap_or_else(|| {
        let s = crate::subagent::chat_text(id);
        ui.sub_text = Some((Instant::now(), s.clone()));
        s
    });
    let mut rows: Vec<Row> = Vec::new();
    for l in text.lines() {
        let style = if l.contains('\u{2713}') {
            st(OK)
        } else if l.contains('\u{2717}') {
            st(BAD)
        } else if l.contains('\u{25b8}') {
            st(DIM)
        } else {
            st(FG)
        };
        rows.extend(wrap(&parse(l, style), r.w));
    }
    let total = rows.len();
    let max = total.saturating_sub(r.h);
    ui.sub_scroll = ui.sub_scroll.min(max);
    let end = total - ui.sub_scroll;
    let start = end.saturating_sub(r.h);
    for (i, row) in rows[start..end].iter().enumerate() {
        g.cells(r.x, r.y + i, row, r.w);
    }
    // Aviso efimero (mensaje entregado o error) sobre la ultima fila de la vista.
    if let Some((t, msg)) = &ui.sub_notice {
        if t.elapsed() < Duration::from_secs(5) && r.h > 0 {
            g.text(
                r.x,
                r.y + r.h - 1,
                &fit(msg, r.w),
                on_bg(WARN, BAR, true),
                r.w,
            );
        }
    }
    scrollbar(g, sbx, r.y, r.h, total, r.h, ui.sub_scroll);
}

fn draw_input(g: &mut Grid, r: Rect, ui: &Ui, side: bool, ms: u128) -> Option<(usize, usize)> {
    if r.h < 3 || r.w < 16 {
        return None;
    }
    let idle = ui.want_line.is_some();
    let border = if idle {
        st(HI)
    } else {
        let f = ((ms as f64 / 350.0).sin() * 0.5 + 0.5) as f32;
        st(intro_lerp(EDGE, HI, f))
    };
    frame_box(g, r, border, false);
    let pw = PROMPT.chars().count();
    let x0 = r.x + 2;
    let tw = r.w.saturating_sub(4 + pw);
    let text_rows = r.h.saturating_sub(3).max(1);
    let (rows, cr, cc) = input_rows(&ui.buf, ui.cur, tw);
    let first = (cr + 1).saturating_sub(text_rows);
    let prompt_style = if idle { stb(HI) } else { stb(DIM) };
    for i in 0..text_rows {
        let y = r.y + 1 + i;
        if first + i == 0 {
            g.text(x0, y, PROMPT, prompt_style, pw);
        }
        if let Some(row) = rows.get(first + i) {
            let s: String = row.iter().collect();
            g.text(x0 + pw, y, &s, st(Rgb(255, 240, 200)), tw);
        }
    }
    if ui.buf.is_empty() {
        let ph = if let Some(id) = &ui.sub_view {
            format!("mensaje para {id}; Enter envia · esc vuelve")
        } else if idle {
            const HINTS: [&str; 4] = [
                "escribe una tarea o / para comandos",
                "prueba /orquestador y habla con tus agentes desde su chat",
                "clic en un agente del panel para chatear con él",
                "/rewind deshace los cambios del último turno",
            ];
            HINTS[((ui.started.elapsed().as_secs() / 5) as usize) % HINTS.len()].to_string()
        } else {
            "trabajando\u{2026} escribe y enter para dejarlo en cola al orquestador".to_string()
        };
        g.text(x0 + pw + 1, r.y + 1, &ph, st(FAINT), tw.saturating_sub(1));
    }
    if r.h >= 4 {
        let keys = if side {
            ""
        } else {
            "f1 ayuda \u{00b7} f2 modelo \u{00b7} f3 pensar \u{00b7} f4 panel \u{00b7} "
        };
        let hint = if idle {
            format!("{keys}enter enviar \u{00b7} alt+enter l\u{ed}nea \u{00b7} / comandos \u{00b7} tab agente \u{00b7} re p\u{e1}g desplaza \u{00b7} ctrl+c salir")
        } else if ui.queued > 0 {
            format!(
                "{keys}enter encola otro mensaje ({} en cola) \u{00b7} esc cancela",
                ui.queued
            )
        } else {
            format!("{keys}enter deja el mensaje en cola \u{00b7} esc cancela \u{00b7} re p\u{e1}g / av p\u{e1}g desplazan")
        };
        g.text(
            x0,
            r.y + r.h - 2,
            &fit(&hint, r.w.saturating_sub(4)),
            st(DIM),
            r.w.saturating_sub(4),
        );
    }
    let y = r.y + 1 + cr.saturating_sub(first);
    let x = x0 + pw + cc;
    Some((x.min(r.x + r.w - 2), y.min(r.y + r.h - 2)))
}

fn draw_keys(g: &mut Grid, r: Rect, ui: &Ui) {
    bracket(g, r, st(EDGE));
    let busy = ui.busy.is_some();
    let items: [(&str, &str, bool); 7] = [
        ("F1", "AYUDA", false),
        ("F2", "MODELO", false),
        ("F3", "PENSAR", false),
        ("F4", "PANEL", false),
        ("TAB", "AGENTE", false),
        ("ESC", "CANCELA", busy),
        ("^C", "SALIR", false),
    ];
    let (x0, x1) = (r.x + 2, r.x + r.w - 2);
    let (mut x, mut y) = (x0, r.y + 1);
    for (k, l, hot) in items {
        let need = k.len() + 2 + l.len();
        if x + need > x1 {
            x = x0;
            y += 1;
        }
        if y >= r.y + r.h - 1 {
            break;
        }
        let chip = on_bg(if hot { WARN } else { HI }, BAR, true);
        x += g.text(x, y, &format!(" {k} "), chip, x1 - x);
        x += 1;
        x += g.text(x, y, l, st(if hot { WARN } else { FG }), x1 - x);
        x += 2;
    }
}

fn draw_side(g: &mut Grid, r: Rect, ui: &mut Ui, s: &Status, ms: u128) {
    if r.h < 9 || r.w < 20 {
        return;
    }
    // Solo se ven los subagentes que estan trabajando: al arrancar no hay ninguno y el lateral
    // queda para el trabajo del orquestador. Los terminados se consultan con /agents.
    let all = agents(ui);
    let live: Vec<crate::subagent::SubInfo> = all
        .iter()
        .filter(|a| matches!(a.status.as_str(), "corriendo" | "en cola"))
        .cloned()
        .collect();
    let others = all.len().saturating_sub(live.len());
    let max_agents = (r.h / 2).clamp(3, 16);
    let ah = if live.is_empty() {
        if others > 0 {
            3
        } else {
            0
        }
    } else {
        (live.len() + 3).clamp(4, max_agents)
    };
    let rh = r.h.saturating_sub(if ah > 0 { ah + 1 } else { 0 });
    if rh < 10 {
        return;
    }
    let mut chh = 2usize;
    let mut gh = 1usize;
    let show_c = rh >= 9 + gh + 1 + 5 + chh;
    let mut extra = rh.saturating_sub(9 + gh + if show_c { 6 + chh } else { 0 });
    // Primero las tareas: el espacio que ocupaba el mapa es para la lista completa.
    let add = extra.min(14);
    gh += add;
    extra -= add;
    if show_c {
        let add = extra.min(4);
        chh += add;
        extra -= add;
    }
    gh += extra;
    let mut y = r.y;
    let ra = Rect {
        x: r.x,
        y,
        w: r.w,
        h: 9 + gh,
    };
    box_activity(g, ra, ui, s, ms, gh);
    y += ra.h + 1;
    if ah > 0 {
        box_agents(
            g,
            Rect {
                x: r.x,
                y,
                w: r.w,
                h: ah,
            },
            ui,
            &live,
            others,
            ms,
        );
        y += ah + 1;
    } else {
        ui.agents_rect = None;
        ui.agents_total = 0;
    }
    if show_c {
        box_sys(
            g,
            Rect {
                x: r.x,
                y,
                w: r.w,
                h: 5 + chh,
            },
            ui,
            chh,
        );
    }
}

/// Lista de subagentes con caché de medio segundo (lee el registro en ~/.jarvis/subagents).
fn agents(ui: &mut Ui) -> Vec<crate::subagent::SubInfo> {
    if ui.subs_at.elapsed() < Duration::from_millis(500) {
        return ui.subs.clone();
    }
    ui.subs_at = Instant::now();
    ui.subs = crate::subagent::list();
    // La cache de actividad no crece con los agentes que ya no existen.
    ui.sub_act.retain(|k, _| ui.subs.iter().any(|s| &s.id == k));
    ui.subs.clone()
}

/// Panel AGENTES: una fila por subagente en marcha (nombre de rol, estado y lo ultimo que hizo).
/// Pulsar una fila abre su chat completo; pulsar la abierta vuelve al registro del orquestador.
fn box_agents(
    g: &mut Grid,
    r: Rect,
    ui: &mut Ui,
    subs: &[crate::subagent::SubInfo],
    others: usize,
    ms: u128,
) {
    bracket(g, r, st(EDGE));
    let (x, w) = (r.x + 2, r.w - 4);
    let running = subs.iter().filter(|s| s.status == "corriendo").count();
    let (state, scolor) = if running > 0 {
        (format!("{running} trabajando"), WARN)
    } else if !subs.is_empty() {
        (format!("{} en cola", subs.len()), DIM)
    } else {
        ("en espera".to_string(), DIM)
    };
    let total = subs.len();
    let rows = r.h.saturating_sub(3);
    let max_off = total.saturating_sub(rows);
    if ui.agents_scroll > max_off {
        ui.agents_scroll = max_off;
    }
    let off = ui.agents_scroll.min(max_off);
    let end = (off + rows).min(total);
    let title = if total > rows {
        format!("AGENTES {}-{}/{}", off + 1, end.max(off + 1), total)
    } else {
        "AGENTES".to_string()
    };
    lr(g, x, r.y + 1, w, &title, stb(HI), &state, stb(scolor));
    ui.agents_rect = Some(r);
    ui.agents_total = total;
    if subs.is_empty() {
        // El panel solo existe para avisar de que hay trabajo hecho: una linea, no una lista.
        let line = format!(
            "\u{25cc} {} subagente(s) terminado(s) \u{b7} /agents para verlos",
            others
        );
        g.text(x, r.y + 2, &fit(&line, w), st(DIM), w);
        return;
    }
    for (i, s) in subs[off..end].iter().enumerate() {
        let y = r.y + 2 + i;
        let (mark, color) = match s.status.as_str() {
            "corriendo" => (
                if (ms / 500) % 2 == 0 {
                    "\u{25cf}"
                } else {
                    "\u{25cb}"
                },
                WARN,
            ),
            "en cola" => ("\u{00b7}", DIM),
            _ => ("\u{25cb}", DIM),
        };
        let head = format!("{} {} ", mark, s.label());
        let used = g.text(x, y, &fit(&head, w), stb(color), w);
        // Lo ultimo que hizo, que es lo que el usuario quiere ver del agente sin abrir su chat.
        let act = ui
            .sub_act
            .get(&s.id)
            .cloned()
            .unwrap_or_else(|| s.task.clone());
        if used + 1 < w {
            g.text(
                x + used + 1,
                y,
                &fit(&act, w - used - 1),
                st(DIM),
                w - used - 1,
            );
        }
        ui.clicks.push((
            Rect {
                x: r.x + 1,
                y,
                w: r.w - 2,
                h: 1,
            },
            s.id.clone(),
        ));
    }
    if total > rows && rows > 0 {
        let bx = r.x + r.w - 2;
        let thumb_len = (rows * rows / total).max(1).min(rows);
        let thumb =
            (off * (rows - thumb_len) / total.saturating_sub(rows).max(1)).min(rows - thumb_len);
        for i in 0..rows {
            let on = i >= thumb && i < thumb + thumb_len;
            g.put(
                bx,
                r.y + 2 + i,
                if on { '\u{2588}' } else { '\u{2502}' },
                st(if on { FG } else { FAINT }),
            );
        }
    }
}

fn box_activity(g: &mut Grid, r: Rect, ui: &mut Ui, s: &Status, ms: u128, gh: usize) {
    bracket(g, r, st(EDGE));
    let (x, w) = (r.x + 2, r.w - 4);
    let mut y = r.y + 1;
    let completed = s
        .todos
        .iter()
        .filter(|(_, status)| status == "completed")
        .count();
    let state = if ui.busy.is_some() {
        let blink = (ms / 500) % 2 == 0;
        let progress = if s.todos.is_empty() {
            String::new()
        } else {
            format!(" {completed}/{}", s.todos.len())
        };
        (
            format!(
                "{} EN CURSO{progress}",
                if blink { '\u{25cf}' } else { '\u{25cb}' }
            ),
            WARN,
        )
    } else if !s.todos.is_empty() && completed < s.todos.len() {
        (format!("PENDIENTE {completed}/{}", s.todos.len()), WARN)
    } else if ui.connected {
        ("EN ESPERA".to_string(), DIM)
    } else {
        ("CONECTANDO".to_string(), WARN)
    };
    // La lista se desplaza con la rueda y con F5/F6: se lee entera, sin resumirla en "+N tareas".
    let total = s.todos.len();
    let rows = gh;
    let max_off = total.saturating_sub(rows);
    if ui.todo_scroll > max_off {
        ui.todo_scroll = max_off;
    }
    let off = ui.todo_scroll.min(max_off);
    let end = (off + rows).min(total);
    let title = if total > rows {
        format!("ACTIVIDAD {}-{}/{}", off + 1, end.max(off + 1), total)
    } else {
        "ACTIVIDAD".to_string()
    };
    lr(g, x, y, w, &title, stb(HI), &state.0, stb(state.1));
    ui.todo_rect = Some(r);
    ui.todo_total = total;
    y += 1;
    let scale = ui.peak.max(25.0);
    let cur = ui.tps.back().copied().unwrap_or(0.0);
    if s.todos.is_empty() {
        idle_wave(g, Rect { x, y, w, h: gh }, ms);
    } else {
        for (row, (content, status)) in s.todos[off..end].iter().enumerate() {
            let (mark, color) = match status.as_str() {
                "completed" => ("\u{2713}", OK),
                "in_progress" => (
                    if (ms / 500) % 2 == 0 {
                        "\u{25b8}"
                    } else {
                        "\u{25b9}"
                    },
                    WARN,
                ),
                "review" => ("\u{25d0}", WARN),
                "error" => ("!", BAD),
                _ => ("\u{25cb}", DIM),
            };
            g.text(x, y + row, &format!("{mark} {content}"), st(color), w);
        }
        if total > rows && rows > 0 {
            // Barra de desplazamiento en el borde interior derecho.
            let bx = r.x + r.w - 2;
            let thumb_len = (rows * rows / total).max(1).min(rows);
            let thumb = (off * (rows - thumb_len) / total.saturating_sub(rows).max(1))
                .min(rows - thumb_len);
            for i in 0..rows {
                let on = i >= thumb && i < thumb + thumb_len;
                g.put(
                    bx,
                    y + i,
                    if on { '\u{2588}' } else { '\u{2502}' },
                    st(if on { FG } else { FAINT }),
                );
            }
        }
    }
    y += gh;
    lr(
        g,
        x,
        y,
        w,
        "VELOCIDAD STREAM",
        st(FG),
        &format!("{cur:.0} tok/s"),
        stb(HI),
    );
    y += 1;
    bar(g, x, y, w, cur / scale, None, FG);
    y += 1;
    let tools = if ui.running.is_empty() {
        pick_fit(
            w,
            "HERRAMIENTAS",
            format!("{} ok \u{00b7} {} err", ui.ok, ui.bad),
            format!("{}/{}", ui.ok, ui.ok + ui.bad),
        )
    } else {
        pick_fit(
            w,
            "HERRAMIENTAS",
            format!("{} en curso \u{00b7} {} ok", ui.running.len(), ui.ok),
            format!("{} en curso", ui.running.len()),
        )
    };
    lr(
        g,
        x,
        y,
        w,
        "HERRAMIENTAS",
        st(FG),
        &tools,
        stb(if ui.bad > 0 && ui.running.is_empty() {
            WARN
        } else {
            HI
        }),
    );
    y += 1;
    let win = s.ctx_win.max(1);
    let pct = s.ctx_used as f32 * 100.0 / win as f32;
    let color = if pct >= 90.0 {
        BAD
    } else if pct >= 70.0 {
        WARN
    } else {
        HI
    };
    let ctx = pick_fit(
        w,
        "CONTEXTO",
        format!("{pct:.1}% \u{00b7} {}/{}", ktok(s.ctx_used), ktok(win)),
        format!("{pct:.1}%"),
    );
    lr(g, x, y, w, "CONTEXTO", st(FG), &ctx, stb(color));
    y += 1;
    let mark = (s.auto_pct > 0).then_some(s.auto_pct as f32 / 100.0);
    bar(
        g,
        x,
        y,
        w,
        pct / 100.0,
        mark,
        if color == HI { FG } else { color },
    );
    y += 1;
    // El estado del enlace ACP vivia en el panel del mapa; ahora cierra el panel de actividad.
    let acp = if !ui.connected {
        ("CONECTANDO", WARN)
    } else if ui.busy.is_some() {
        ("TRANSMITIENDO", WARN)
    } else {
        ("ESTABLE", TEAL)
    };
    lr(
        g,
        x,
        y,
        w,
        &format!("ENLACE {} ACP", crate::ext::backend_name().to_uppercase()),
        st(FG),
        acp.0,
        stb(acp.1),
    );
}

fn box_sys(g: &mut Grid, r: Rect, ui: &Ui, chh: usize) {
    bracket(g, r, st(EDGE));
    let (x, w) = (r.x + 2, r.w - 4);
    let mut y = r.y + 1;
    let cpu = ui
        .cpu
        .back()
        .map(|c| format!("{c:.1}%"))
        .unwrap_or_else(|| "--".to_string());
    lr(g, x, y, w, "CPU DEL SISTEMA", st(FG), &cpu, stb(HI));
    y += 1;
    let vals: Vec<f32> = ui.cpu.iter().map(|v| v / 100.0).collect();
    graph(g, Rect { x, y, w, h: chh }, &vals);
    y += chh;
    let (frac, label) = match ui.mem {
        Some((used, total)) if total > 0 => {
            let gb = |b: u64| b as f64 / 1_073_741_824.0;
            let pct = used as f64 * 100.0 / total as f64;
            let label = pick_fit(
                w,
                "MEMORIA RAM",
                format!("{pct:.1}% \u{00b7} {:.1}/{:.0} GB", gb(used), gb(total)),
                format!("{pct:.1}%"),
            );
            (used as f32 / total as f32, label)
        }
        _ => (0.0, "--".to_string()),
    };
    lr(g, x, y, w, "MEMORIA RAM", st(FG), &label, stb(HI));
    y += 1;
    bar(g, x, y, w, frac, None, if frac >= 0.9 { BAD } else { FG });
}

fn draw_suggest(g: &mut Grid, main: Rect, sug: &[(&str, &str)], sel: usize) {
    if main.h < 6 {
        return;
    }
    let n = sug.len().min(main.h.saturating_sub(4));
    let w = main.w.saturating_sub(6).min(66);
    let r = Rect {
        x: main.x + 2,
        y: main.y + main.h - 2 - (n + 2) + 1,
        w,
        h: n + 2,
    };
    g.fill(r, on_bg(FG, POP, false));
    frame_box(g, r, on_bg(EDGE, POP, false), false);
    let sel = sel.min(sug.len().saturating_sub(1));
    let first = (sel + 1).saturating_sub(n);
    for (i, (c, d)) in sug.iter().enumerate().skip(first).take(n) {
        let y = r.y + 1 + i - first;
        let on = i == sel;
        let row = Rect {
            x: r.x + 1,
            y,
            w: r.w - 2,
            h: 1,
        };
        if on {
            g.fill(row, on_bg(HI, BAR, true));
        }
        let bg = if on { BAR } else { POP };
        let used = g.text(
            r.x + 2,
            y,
            if on { "\u{25b8} " } else { "  " },
            on_bg(HI, bg, true),
            2,
        );
        let cmd = format!("{c:<14}");
        let used2 = g.text(
            r.x + 2 + used,
            y,
            &cmd,
            on_bg(HI, bg, on),
            r.w.saturating_sub(4 + used),
        );
        g.text(
            r.x + 2 + used + used2,
            y,
            d,
            on_bg(if on { Rgb(255, 240, 200) } else { DIM }, bg, false),
            r.w.saturating_sub(4 + used + used2),
        );
    }
}

fn centered(main: Rect, w: usize, h: usize) -> Rect {
    let w = w.min(main.w.saturating_sub(4)).max(10);
    let h = h.min(main.h.saturating_sub(2)).max(3);
    Rect {
        x: main.x + (main.w.saturating_sub(w)) / 2,
        y: main.y + (main.h.saturating_sub(h)) / 2,
        w,
        h,
    }
}

fn draw_pick(g: &mut Grid, main: Rect, p: &Pick) {
    let vis = p.items.len().min(10).min(main.h.saturating_sub(6)).max(1);
    let longest = p.items.iter().map(|i| width_of(i)).max().unwrap_or(0);
    let r = centered(
        main,
        (longest + 16).max(width_of(&p.title) + 8).max(46),
        vis + 4,
    );
    let vis = vis.min(r.h.saturating_sub(4));
    g.fill(r, on_bg(FG, POP, false));
    frame_box(g, r, on_bg(HI, POP, true), true);
    let title = format!(" {} ", p.title.to_uppercase());
    g.text(
        r.x + 3,
        r.y,
        &title,
        on_bg(HI, POP, true),
        r.w.saturating_sub(6),
    );
    let start = (p.sel + 1).saturating_sub(vis);
    for (k, i) in (start..(start + vis).min(p.items.len())).enumerate() {
        let y = r.y + 1 + k;
        let on = i == p.sel;
        let bg = if on { BAR } else { POP };
        if on {
            g.fill(
                Rect {
                    x: r.x + 1,
                    y,
                    w: r.w - 2,
                    h: 1,
                },
                on_bg(HI, BAR, true),
            );
        }
        let mark = if i == p.current { "  (actual)" } else { "" };
        let used = g.text(
            r.x + 2,
            y,
            if on { "\u{25b8} " } else { "  " },
            on_bg(HI, bg, true),
            2,
        );
        let room = r.w.saturating_sub(5 + used + mark.len());
        let used2 = g.text(
            r.x + 2 + used,
            y,
            &fit(&p.items[i], room),
            on_bg(if on { HI } else { FG }, bg, on),
            room,
        );
        g.text(
            r.x + 2 + used + used2,
            y,
            mark,
            on_bg(DIM, bg, false),
            mark.len(),
        );
    }
    if p.items.len() > vis {
        let more = format!(" {}/{} ", p.sel + 1, p.items.len());
        g.text(
            r.x + r.w - 2 - more.len(),
            r.y + r.h - 1,
            &more,
            on_bg(DIM, POP, false),
            more.len(),
        );
    }
    g.text(
        r.x + 2,
        r.y + r.h - 2,
        "\u{2191}\u{2193} elegir \u{00b7} enter confirmar \u{00b7} esc cancelar",
        on_bg(DIM, POP, false),
        r.w.saturating_sub(4),
    );
}

fn draw_ask(g: &mut Grid, main: Rect, a: &Ask) {
    let w = main
        .w
        .saturating_sub(8)
        .clamp(30, 84)
        .min(main.w.saturating_sub(4));
    let inner = w.saturating_sub(4);
    let mut detail: Vec<Row> = Vec::new();
    for d in &a.detail {
        detail.extend(wrap(d, inner));
    }
    let max_detail = main.h.saturating_sub(9).min(10);
    let cut = detail.len() > max_detail;
    detail.truncate(max_detail);
    let h = 5 + detail.len() + usize::from(cut);
    let r = centered(main, w, h);
    g.fill(r, on_bg(FG, POP, false));
    frame_box(g, r, on_bg(WARN, POP, true), true);
    g.text(
        r.x + 3,
        r.y,
        " PERMISO REQUERIDO ",
        on_bg(WARN, POP, true),
        r.w.saturating_sub(6),
    );
    let mut y = r.y + 1;
    g.text(
        r.x + 2,
        y,
        &fit(&a.title, inner),
        on_bg(HI, POP, true),
        inner,
    );
    y += 1;
    for row in &detail {
        if y >= r.y + r.h - 3 {
            break;
        }
        let row: Row = row
            .iter()
            .map(|(c, s)| {
                (
                    *c,
                    Style {
                        bg: Some(s.bg.unwrap_or(POP)),
                        ..*s
                    },
                )
            })
            .collect();
        g.cells(r.x + 2, y, &row, inner);
        y += 1;
    }
    if cut {
        g.text(r.x + 2, y, "\u{2026}", on_bg(DIM, POP, false), 1);
    }
    let yo = r.y + r.h - 2;
    let mut x = r.x + 2;
    for (k, l) in [("S", "una vez"), ("T", "siempre"), ("N", "no")] {
        x += g.text(x, yo, &format!("[{k}]"), on_bg(HI, POP, true), inner);
        x += g.text(x, yo, &format!(" {l}    "), on_bg(FG, POP, false), inner);
    }
}

// ---------- hilos ----------

fn render_loop() {
    let Some(hooks) = HOOKS.get() else { return };
    let t0 = Instant::now();
    let mut prev: Vec<String> = Vec::new();
    let mut size = (0usize, 0usize);
    let mut last_draw = Instant::now() - Duration::from_secs(5);
    let mut last_sample = Instant::now() - Duration::from_secs(5);
    let mut cpu_prev: Option<(u64, u64)> = None;
    while on() {
        thread::sleep(Duration::from_millis(33));
        if last_sample.elapsed() >= Duration::from_millis(500) {
            last_sample = Instant::now();
            let now = sys::cpu_times();
            let pct = match (cpu_prev, now) {
                (Some((i0, a0)), Some((i1, a1))) if a1 > a0 => {
                    Some(100.0 * (1.0 - i1.saturating_sub(i0) as f32 / (a1 - a0) as f32))
                }
                _ => None,
            };
            if now.is_some() {
                cpu_prev = now;
            }
            let mem = sys::mem();
            with(|ui| {
                ui.sample(pct, mem);
                ui.dirty = true;
            });
        }
        let (w, h) = terminal::size()
            .map(|(w, h)| (w as usize, h as usize))
            .unwrap_or((80, 24));
        let (dirty, busy, idle_ribbon) =
            with(|ui| (ui.dirty, ui.busy.is_some(), ui.todo_total == 0)).unwrap_or((false, false, false));
        let since = last_draw.elapsed();
        let due = dirty
            || (w, h) != size
            || since >= Duration::from_secs(1)
            || (busy && since >= Duration::from_millis(90))
            || (idle_ribbon && since >= Duration::from_millis(120));
        if !due {
            continue;
        }
        // El estado se lee antes de tomar el candado de la interfaz: sus funciones usan otros candados.
        let status = (hooks.status)();
        let ms = t0.elapsed().as_millis();
        let built = {
            let mut g = lock();
            match g.as_mut() {
                Some(ui) => {
                    ui.dirty = false;
                    Some(frame(ui, &status, w, h, ms))
                }
                None => None,
            }
        };
        let Some((grid, cursor)) = built else { break };
        let _d = DRAW.lock().unwrap_or_else(|e| e.into_inner());
        if !on() {
            break;
        }
        let mut s = String::from("\x1b[?2026h\x1b[?25l");
        if (w, h) != size {
            prev.clear();
            size = (w, h);
            s.push_str("\x1b[0m\x1b[2J");
        }
        let mut rows = Vec::with_capacity(grid.h);
        for y in 0..grid.h {
            let row = grid.row_ansi(y);
            if prev.get(y) != Some(&row) {
                let _ = write!(s, "\x1b[{};1H{}", y + 1, row);
            }
            rows.push(row);
        }
        prev = rows;
        if let Some((x, y)) = cursor {
            let _ = write!(s, "\x1b[{};{}H\x1b[?25h", y + 1, x + 1);
        }
        s.push_str("\x1b[?2026l");
        let mut out = io::stdout();
        let _ = out.write_all(s.as_bytes());
        let _ = out.flush();
        last_draw = Instant::now();
    }
}

fn input_loop() {
    let mut pending: Option<Event> = None;
    while on() {
        let ev = match pending.take() {
            Some(e) => e,
            None => match event::poll(Duration::from_millis(120)) {
                Ok(true) => match event::read() {
                    Ok(e) => e,
                    Err(_) => break,
                },
                Ok(false) => continue,
                Err(_) => break,
            },
        };
        if let Event::Key(k) = &ev {
            if k.kind == KeyEventKind::Release {
                continue;
            }
            // Un texto pegado llega como teclas seguidas: un Enter con mas teclas detras es un salto de linea.
            let plain_enter = k.code == KeyCode::Enter
                && !k
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
            if plain_enter && editing() {
                if let Some(next) = paste_follows() {
                    with(|ui| {
                        ui.insert('\n');
                        ui.dirty = true;
                    });
                    pending = Some(next);
                    continue;
                }
            }
        }
        handle(ev);
    }
}

fn editing() -> bool {
    with(|ui| ui.ask.is_none() && ui.pick.is_none()).unwrap_or(false)
}

/// Rueda sobre los paneles del lateral: mueve la lista de tareas o la de subagentes, no el registro.
fn wheel_list(ui: &mut Ui, x: usize, y: usize, up: bool) -> bool {
    let inside = |r: Option<Rect>| {
        r.map(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
            .unwrap_or(false)
    };
    let step = 3usize;
    if inside(ui.todo_rect) {
        let max = ui.todo_total.saturating_sub(1);
        ui.todo_scroll = if up {
            ui.todo_scroll.saturating_sub(step)
        } else {
            (ui.todo_scroll + step).min(max)
        };
        return true;
    }
    if inside(ui.agents_rect) {
        let max = ui.agents_total.saturating_sub(1);
        ui.agents_scroll = if up {
            ui.agents_scroll.saturating_sub(step)
        } else {
            (ui.agents_scroll + step).min(max)
        };
        return true;
    }
    false
}

fn paste_follows() -> Option<Event> {
    while event::poll(Duration::from_millis(30)).unwrap_or(false) {
        let next = event::read().ok()?;
        if matches!(&next, Event::Key(n) if n.kind == KeyEventKind::Release) {
            continue;
        }
        return Some(next);
    }
    None
}

fn handle(ev: Event) {
    // Intro activa: cualquier tecla la salta (salvo Ctrl+C, que ademas pasa al flujo normal).
    if let Event::Key(k) = &ev {
        if k.kind != KeyEventKind::Release {
            let skip = with(|ui| {
                let done = ui.intro_done;
                ui.intro_done = true;
                done
            })
            .unwrap_or(true);
            let ctrl_c = matches!(k.code, KeyCode::Char('c'))
                && k.modifiers.contains(KeyModifiers::CONTROL);
            if !skip && !ctrl_c {
                with(|ui| ui.dirty = true);
                return;
            }
        }
    }
    match ev {
        Event::Key(k) => key(k),
        Event::Mouse(m) => match m.kind {
            MouseEventKind::ScrollUp => {
                with(|ui| {
                    if ui.sub_view.is_some() {
                        ui.sub_scroll += 3;
                    } else if !wheel_list(ui, m.column as usize, m.row as usize, true) {
                        ui.scroll += 3;
                    }
                    ui.dirty = true;
                });
            }
            MouseEventKind::ScrollDown => {
                with(|ui| {
                    if ui.sub_view.is_some() {
                        ui.sub_scroll = ui.sub_scroll.saturating_sub(3);
                    } else if !wheel_list(ui, m.column as usize, m.row as usize, false) {
                        ui.scroll = ui.scroll.saturating_sub(3);
                    }
                    ui.dirty = true;
                });
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let (cx, cy) = (m.column as usize, m.row as usize);
                with(|ui| {
                    // Un click en una fila del panel AGENTES abre (o cierra) el chat de ese subagente.
                    let hit = ui
                        .clicks
                        .iter()
                        .find(|(r, _)| cx >= r.x && cx < r.x + r.w && cy >= r.y && cy < r.y + r.h)
                        .map(|(_, id)| id.clone());
                    if let Some(id) = hit {
                        if ui.sub_view.as_deref() == Some(id.as_str()) {
                            ui.sub_view = None;
                            ui.sub_text = None;
                        } else {
                            ui.sub_view = Some(id);
                            ui.sub_scroll = 0;
                            ui.sub_text = None;
                        }
                        ui.dirty = true;
                    }
                });
            }
            _ => {}
        },
        Event::Paste(pasted) => {
            if editing() {
                with(|ui| {
                    ui.insert_text(&pasted);
                    ui.dirty = true;
                });
            }
        }
        Event::Resize(..) => {
            with(|ui| ui.dirty = true);
        }
        _ => {}
    }
}

fn key(k: KeyEvent) {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    if matches!(k.code, KeyCode::Char(character) if ctrl && character.eq_ignore_ascii_case(&'v'))
        && editing()
    {
        match crate::clipboard::paste() {
            Ok(pasted) => {
                with(|ui| {
                    ui.insert_text(&pasted);
                    ui.dirty = true;
                });
            }
            Err(error) => system(&format!("no pude pegar: {error}")),
        }
        return;
    }
    // Las sugerencias y el cambio de agente son funciones de main.rs: se llaman sin el candado tomado.
    let text: String = with(|ui| ui.buf.iter().collect()).unwrap_or_default();
    let sug = HOOKS.get().map(|h| (h.suggest)(&text)).unwrap_or_default();
    let mut cycle = false;
    let mut steer: Option<String> = None;
    {
        let mut g = lock();
        let Some(ui) = g.as_mut() else { return };
        ui.dirty = true;
        if let Some(a) = ui.ask.take() {
            let ans = match k.code {
                KeyCode::Char('c') if ctrl => Some('n'),
                KeyCode::Char(c) => match c.to_ascii_lowercase() {
                    's' | 'y' | '1' => Some('s'),
                    't' | 'a' | '2' => Some('t'),
                    'n' | '3' => Some('n'),
                    _ => None,
                },
                KeyCode::Esc => Some('n'),
                _ => None,
            };
            match ans {
                Some(c) => {
                    let _ = a.tx.send(c);
                }
                None => ui.ask = Some(a),
            }
            return;
        }
        if let Some(p) = ui.pick.as_mut() {
            let n = p.items.len();
            let done = match k.code {
                KeyCode::Up => {
                    p.sel = if p.sel == 0 { n - 1 } else { p.sel - 1 };
                    None
                }
                KeyCode::Down => {
                    p.sel = (p.sel + 1) % n;
                    None
                }
                KeyCode::PageUp => {
                    p.sel = p.sel.saturating_sub(10);
                    None
                }
                KeyCode::PageDown => {
                    p.sel = (p.sel + 10).min(n - 1);
                    None
                }
                KeyCode::Home => {
                    p.sel = 0;
                    None
                }
                KeyCode::End => {
                    p.sel = n - 1;
                    None
                }
                KeyCode::Enter => Some(Some(p.sel)),
                KeyCode::Esc => Some(None),
                KeyCode::Char('c') if ctrl => Some(None),
                _ => None,
            };
            if let Some(r) = done {
                if let Some(p) = ui.pick.take() {
                    let _ = p.tx.send(r);
                }
            }
            return;
        }
        let page = ui.log_h.saturating_sub(2).max(1);
        let busy = ui.busy.is_some();
        // Con el chat de un subagente abierto: Enter envia lo escrito a ese agente, esc vuelve
        // al registro y Re Pag/Av Pag lo desplazan. 'q' cierra solo con el buffer vacio (si no, no
        // se podria escribir un mensaje que empiece por q).
        if ui.sub_view.is_some() {
            match k.code {
                KeyCode::Esc => {
                    ui.sub_view = None;
                    ui.sub_text = None;
                    ui.sub_notice = None;
                    return;
                }
                KeyCode::Char('q') if ui.buf.is_empty() && !ctrl => {
                    ui.sub_view = None;
                    ui.sub_text = None;
                    ui.sub_notice = None;
                    return;
                }
                KeyCode::Enter if !alt && !shift => {
                    let texto: String = ui
                        .buf
                        .iter()
                        .collect::<String>()
                        .trim()
                        .to_string();
                    if !texto.is_empty() {
                        let id = ui.sub_view.clone().unwrap_or_default();
                        ui.clear_input();
                        match crate::subagent::send_message(&id, "lider", &texto) {
                            Ok(msg) => {
                                ui.sub_notice = Some((Instant::now(), format!("\u{2713} {msg}")))
                            }
                            Err(e) => {
                                ui.sub_notice = Some((Instant::now(), format!("\u{2717} {e}")))
                            }
                        }
                        // El aviso se ve en la vista; el transcript se refresca en el proximo tick.
                        ui.sub_text = None;
                        return;
                    }
                }
                KeyCode::PageUp => {
                    ui.sub_scroll += page;
                    return;
                }
                KeyCode::PageDown => {
                    ui.sub_scroll = ui.sub_scroll.saturating_sub(page);
                    return;
                }
                _ => {}
            }
        }
        match k.code {
            KeyCode::F(4) => {
                ui.panel = !ui.panel;
                return;
            }
            KeyCode::F(5) => {
                ui.todo_scroll = ui.todo_scroll.saturating_sub(1);
                return;
            }
            KeyCode::F(6) => {
                ui.todo_scroll = (ui.todo_scroll + 1).min(ui.todo_total.saturating_sub(1));
                return;
            }
            KeyCode::F(7) => {
                ui.agents_scroll = ui.agents_scroll.saturating_sub(1);
                return;
            }
            KeyCode::F(8) => {
                ui.agents_scroll = (ui.agents_scroll + 1).min(ui.agents_total.saturating_sub(1));
                return;
            }
            KeyCode::PageUp => {
                ui.scroll += page;
                return;
            }
            KeyCode::PageDown => {
                ui.scroll = ui.scroll.saturating_sub(page);
                return;
            }
            KeyCode::Up if ctrl || shift => {
                ui.scroll += 1;
                return;
            }
            KeyCode::Down if ctrl || shift => {
                ui.scroll = ui.scroll.saturating_sub(1);
                return;
            }
            KeyCode::Home if ctrl => {
                ui.scroll = usize::MAX / 2;
                return;
            }
            KeyCode::End if ctrl => {
                ui.scroll = 0;
                return;
            }
            KeyCode::Esc if busy => {
                ESC.store(true, Ordering::SeqCst);
                return;
            }
            KeyCode::Char('c') if ctrl && busy && ui.buf.is_empty() => {
                ESC.store(true, Ordering::SeqCst);
                return;
            }
            KeyCode::Esc => {
                if ui.scroll > 0 {
                    ui.scroll = 0;
                } else if !sug.is_empty() {
                    ui.clear_input();
                }
                return;
            }
            _ => {}
        }
        let idle = ui.want_line.is_some();
        match k.code {
            KeyCode::F(1) if idle => ui.finish(Some("/help".to_string())),
            KeyCode::F(2) if idle => ui.finish(Some("/model".to_string())),
            KeyCode::F(3) if idle => ui.finish(Some("/think".to_string())),
            KeyCode::Char('c') if ctrl => {
                if !ui.buf.is_empty() {
                    crate::clipboard::clear();
                    ui.clear_input();
                } else if idle {
                    ui.finish(None);
                }
            }
            KeyCode::Char('d') if ctrl && ui.buf.is_empty() && idle => ui.finish(None),
            KeyCode::Char('j') if ctrl => ui.insert('\n'),
            KeyCode::Enter if alt || shift => ui.insert('\n'),
            KeyCode::Enter => {
                if !sug.is_empty() {
                    ui.buf = sug[ui.sel.min(sug.len() - 1)].0.chars().collect();
                    ui.cur = ui.buf.len();
                    ui.sel = 0;
                }
                let t: String = ui.buf.iter().collect::<String>().trim().to_string();
                if !t.is_empty() {
                    if idle {
                        ui.clear_input();
                        ui.history.push(t.clone());
                        ui.scroll = 0;
                        ui.finish(Some(t));
                    } else {
                        // Una instrucción normal debe recuperar el control del orquestador. Se
                        // guarda primero y se pide la misma cancelación cooperativa que usa Esc;
                        // así el turno largo termina, read_line toma el mensaje y no se pierde.
                        steer = Some(t.clone());
                        ui.clear_input();
                        ui.history.push(t.clone());
                        ui.scroll = 0;
                    }
                }
            }
            KeyCode::Tab if sug.is_empty() && ui.buf.is_empty() => cycle = true,
            KeyCode::Tab => {
                if !sug.is_empty() {
                    ui.buf = sug[ui.sel.min(sug.len() - 1)].0.chars().collect();
                    ui.cur = ui.buf.len();
                    ui.sel = 0;
                }
            }
            KeyCode::Char('u') if ctrl => {
                crate::clipboard::clear();
                ui.clear_input();
            }
            KeyCode::Char('a') if ctrl => ui.cur = 0,
            KeyCode::Char('e') if ctrl => ui.cur = ui.buf.len(),
            KeyCode::Char(c) if !ctrl => {
                ui.insert(c);
                ui.sel = 0;
                ui.hidx = None;
            }
            KeyCode::Backspace => {
                if ui.cur > 0 {
                    ui.cur -= 1;
                    let i = ui.cur;
                    ui.buf.remove(i);
                    ui.sel = 0;
                }
            }
            KeyCode::Delete => {
                if ui.cur < ui.buf.len() {
                    let i = ui.cur;
                    ui.buf.remove(i);
                }
            }
            KeyCode::Left => ui.cur = ui.cur.saturating_sub(1),
            KeyCode::Right => ui.cur = (ui.cur + 1).min(ui.buf.len()),
            KeyCode::Home => ui.cur = 0,
            KeyCode::End => ui.cur = ui.buf.len(),
            KeyCode::Up => {
                if !sug.is_empty() {
                    ui.sel = if ui.sel == 0 {
                        sug.len() - 1
                    } else {
                        ui.sel - 1
                    };
                } else if !ui.history.is_empty() {
                    let i = match ui.hidx {
                        None => ui.history.len() - 1,
                        Some(0) => 0,
                        Some(i) => i - 1,
                    };
                    ui.hidx = Some(i);
                    ui.buf = ui.history[i].chars().collect();
                    ui.cur = ui.buf.len();
                }
            }
            KeyCode::Down => {
                if !sug.is_empty() {
                    ui.sel = (ui.sel + 1) % sug.len();
                } else if let Some(i) = ui.hidx {
                    if i + 1 < ui.history.len() {
                        ui.hidx = Some(i + 1);
                        ui.buf = ui.history[i + 1].chars().collect();
                    } else {
                        ui.hidx = None;
                        ui.buf.clear();
                    }
                    ui.cur = ui.buf.len();
                }
            }
            _ => {}
        }
    }
    if let Some(t) = steer {
        // Hablar con los subagentes (o pararlos) no espera a que el orquestador termine su paso:
        // trabajan en procesos aparte y el turno puede durar minutos. Se atiende al momento.
        if let Some(job) = urgent_command(&t) {
            let aviso = t.clone();
            with(|ui| ui.system(&format!("{aviso} \u{2192} atendido sin esperar al turno")));
            thread::spawn(move || {
                let out = job();
                system(&out);
            });
            return;
        }
        if cancel_request(&t) {
            ESC.store(true, Ordering::SeqCst);
            with(|ui| ui.system("cancelación solicitada; deteniendo el turno actual"));
            return;
        }
        ESC.store(true, Ordering::SeqCst);
        let n = push_queued(&t);
        // Los subagentes se enteran ya, aunque el orquestador siga con su paso: el aviso no
        // espera a que termine el turno.
        let sent = crate::subagent::broadcast_user(&t);
        with(|ui| {
            ui.system(&format!(
                "interrumpiendo el turno actual; mensaje en cola ({n}) para el orquestador{}",
                if sent > 0 {
                    format!(" \u{b7} ya se aviso a {sent} subagente(s)")
                } else {
                    String::new()
                }
            ));
        });
    }
    if cycle {
        if let Some(h) = HOOKS.get() {
            (h.cycle_agent)();
        }
        with(|ui| ui.dirty = true);
    }
}

// ---------- sistema: CPU, RAM y hora local ----------

mod sys {
    #[cfg(windows)]
    mod imp {
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        struct FileTime {
            lo: u32,
            hi: u32,
        }

        // Disposicion fijada por Win32: los campos que no se leen tienen que existir igual.
        #[repr(C)]
        #[derive(Default)]
        #[allow(dead_code)]
        struct MemStatus {
            len: u32,
            load: u32,
            total: u64,
            avail: u64,
            total_page: u64,
            avail_page: u64,
            total_virt: u64,
            avail_virt: u64,
            avail_ext: u64,
        }

        #[repr(C)]
        #[derive(Default)]
        #[allow(dead_code)]
        struct SysTime {
            year: u16,
            month: u16,
            dow: u16,
            day: u16,
            hour: u16,
            min: u16,
            sec: u16,
            ms: u16,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GetSystemTimes(
                idle: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
            fn GlobalMemoryStatusEx(buf: *mut MemStatus) -> i32;
            fn GetLocalTime(t: *mut SysTime);
        }

        fn ticks(t: FileTime) -> u64 {
            ((t.hi as u64) << 32) | t.lo as u64
        }

        /// (tiempo inactivo, tiempo total) de todos los nucleos. El tiempo de kernel ya incluye el inactivo.
        pub fn cpu_times() -> Option<(u64, u64)> {
            let (mut i, mut k, mut u) = (
                FileTime::default(),
                FileTime::default(),
                FileTime::default(),
            );
            // SAFETY: los tres punteros apuntan a FILETIME validos en la pila durante la llamada.
            if unsafe { GetSystemTimes(&mut i, &mut k, &mut u) } == 0 {
                return None;
            }
            Some((ticks(i), ticks(k) + ticks(u)))
        }

        /// (bytes en uso, bytes totales) de la memoria fisica.
        pub fn mem() -> Option<(u64, u64)> {
            let mut m = MemStatus {
                len: std::mem::size_of::<MemStatus>() as u32,
                ..Default::default()
            };
            // SAFETY: dwLength lleva el tamaño de la estructura, como pide la API.
            if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 || m.total == 0 {
                return None;
            }
            Some((m.total - m.avail, m.total))
        }

        pub fn clock() -> (u32, u32, u32, u32) {
            let mut t = SysTime::default();
            // SAFETY: GetLocalTime solo escribe en la estructura que se le pasa.
            unsafe { GetLocalTime(&mut t) };
            (t.hour as u32, t.min as u32, t.sec as u32, t.ms as u32)
        }
    }

    #[cfg(not(windows))]
    mod imp {
        pub fn cpu_times() -> Option<(u64, u64)> {
            let t = std::fs::read_to_string("/proc/stat").ok()?;
            let v: Vec<u64> = t
                .lines()
                .next()?
                .split_whitespace()
                .skip(1)
                .filter_map(|x| x.parse().ok())
                .collect();
            if v.len() < 4 {
                return None;
            }
            let idle = v[3] + v.get(4).copied().unwrap_or(0);
            Some((idle, v.iter().sum()))
        }

        pub fn mem() -> Option<(u64, u64)> {
            let t = std::fs::read_to_string("/proc/meminfo").ok()?;
            let kb = |k: &str| {
                t.lines()
                    .find(|l| l.starts_with(k))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u64>().ok())
            };
            let (total, avail) = (kb("MemTotal:")?, kb("MemAvailable:")?);
            Some(((total - avail) * 1024, total * 1024))
        }

        // Sin libc no hay zona horaria: fuera de Windows la hora va en UTC.
        pub fn clock() -> (u32, u32, u32, u32) {
            let d = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let s = d.as_secs() % 86_400;
            (
                (s / 3600) as u32,
                (s / 60 % 60) as u32,
                (s % 60) as u32,
                d.subsec_millis(),
            )
        }
    }

    pub use imp::*;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status {
            model: "claude-opus-5.5".to_string(),
            effort: "alto".to_string(),
            mode: "BUILD",
            auto: true,
            review: true,
            yolo: false,
            agent: String::new(),
            ctx_used: 156_000,
            ctx_win: 200_000,
            auto_pct: 80,
            team: "EQUIPO 1/2 trabajando \u{b7} 1/3 tareas".to_string(),
            todos: vec![
                ("analizar el cambio".to_string(), "completed".to_string()),
                (
                    "implementar la interfaz".to_string(),
                    "in_progress".to_string(),
                ),
                ("ejecutar pruebas".to_string(), "pending".to_string()),
            ],
        }
    }

    fn sample_ui() -> Ui {
        let mut ui = Ui::new("C:\\Users\\User\\Pictures\\Nueva carpeta".to_string());
        ui.intro_done = true;
        ui.connected = true;
        ui.task = "mejora la interfaz de real-cli".to_string();
        ui.system("enlace establecido \u{00b7} sesi\u{f3}n lista");
        ui.push(Vec::new(), None, None);
        let mut c: Row = Vec::new();
        seg(&mut c, "  [10:28:04.558] ", st(DIM));
        seg(&mut c, "[TAREA] ", stb(HI));
        seg(&mut c, "mejora la interfaz de real-cli", stb(HI));
        ui.push(c, None, None);
        ui.push(parse("\x1b[38;2;255;204;64m\u{25c6}\x1b[0m Voy a revisar `src/main.rs` y el **render** actual.", BASE), None, None);
        ui.push(parse("  \x1b[38;2;156;132;72m[10:28:04.592]\x1b[0m \x1b[1;38;2;255;204;64m[LECTURA]\x1b[0m \x1b[1;38;2;255;240;200mjarvis/read\x1b[0m", BASE), Some(Tag::Ok), Some("a"));
        ui.push(
            parse("    \x1b[38;2;156;132;72msrc/main.rs\x1b[0m", BASE),
            None,
            None,
        );
        ui.push(parse("  \x1b[38;2;156;132;72m[10:28:04.882]\x1b[0m \x1b[1;38;2;255;204;64m[COMANDO]\x1b[0m \x1b[1;38;2;255;240;200mjarvis/bash\x1b[0m", BASE), Some(Tag::Run), Some("b"));
        ui.push(
            parse(
                "    \x1b[38;2;156;132;72m$ cargo build --release\x1b[0m",
                BASE,
            ),
            None,
            None,
        );
        ui.push(parse("  \x1b[38;2;156;132;72m[10:28:05.102]\x1b[0m \x1b[1;38;2;255;204;64m[EDICI\u{d3}N]\x1b[0m \x1b[1;38;2;255;240;200mjarvis/edit\x1b[0m", BASE), Some(Tag::Fail), Some("c"));
        ui.push(
            parse(
                "    \x1b[48;2;58;24;28m\x1b[38;2;255;102;76m- fn render(buf: &[char]) {\x1b[0m",
                BASE,
            ),
            None,
            None,
        );
        ui.push(parse("    \x1b[48;2;22;50;30m\x1b[38;2;140;214;98m+ fn render(buf: &[char], hud: &Hud) {\x1b[0m", BASE), None, None);
        ui.running
            .push(("b".to_string(), "jarvis/bash".to_string()));
        ui.busy = Some(Instant::now());
        ui.busy_stamp = "[10:28:04.882]".to_string();
        ui.label = "pensando\u{2026}".to_string();
        ui.thought = "Reparto el trabajo en tres piezas independientes: el render del lateral, el\npanel de agentes y el reparto de archivos entre subagentes. Antes de tocar\nnada compruebo quien tiene cada archivo y dejo el ambito de cada agente.".to_string();
        ui.can_cancel = true;
        for i in 0..120 {
            push_cap(
                &mut ui.tps,
                ((i as f32 * 0.37).sin().abs() * 60.0) + if i % 17 == 0 { 90.0 } else { 0.0 },
            );
            push_cap(
                &mut ui.cpu,
                20.0 + (i as f32 * 0.5).sin() * 8.0 + (i % 7) as f32,
            );
        }
        ui.peak = 150.0;
        ui.mem = Some((12_884_901_888, 17_179_869_184));
        ui.ok = 12;
        ui.bad = 1;
        ui.buf = "agent_run --orchestrate".chars().collect();
        ui.cur = ui.buf.len();
        ui.want_line = None;
        ui
    }

    #[test]
    fn parse_reads_truecolor_and_reset() {
        let r = parse("\x1b[1;38;2;1;2;3mA\x1b[0mB", BASE);
        assert_eq!(r.len(), 2);
        assert_eq!(
            r[0],
            (
                'A',
                Style {
                    fg: Rgb(1, 2, 3),
                    bg: None,
                    bold: true
                }
            )
        );
        assert_eq!(r[1], ('B', BASE));
    }

    #[test]
    fn parse_reads_256_colors_and_backgrounds() {
        let r = parse("\x1b[38;5;245m\x1b[48;2;9;8;7mX", BASE);
        assert_eq!(r[0].1.fg, Rgb(138, 138, 138));
        assert_eq!(r[0].1.bg, Some(Rgb(9, 8, 7)));
    }

    #[test]
    fn parse_skips_osc_and_controls() {
        let r = parse("\x1b]0;titulo\x07a\rb\x01", BASE);
        let s: String = r.iter().map(|c| c.0).collect();
        assert_eq!(s, "ab");
    }

    #[test]
    fn wide_chars_take_two_columns() {
        assert_eq!(cw('漢'), 2);
        assert_eq!(cw('a'), 1);
        assert_eq!(cw('\u{301}'), 0);
        assert_eq!(cw('✓'), 1);
    }

    #[test]
    fn wrap_never_exceeds_width_and_keeps_indent() {
        let line = parse(
            "    uno dos tres cuatro cinco seis siete ocho nueve diez once doce trece catorce",
            BASE,
        );
        let rows = wrap(&line, 20);
        assert!(rows.len() > 2);
        for r in &rows {
            assert!(r.iter().map(|c| cw(c.0)).sum::<usize>() <= 20);
        }
        for r in &rows[1..] {
            assert!(r.iter().take(4).all(|c| c.0 == ' '));
        }
    }

    #[test]
    fn wrap_hard_breaks_long_words_and_wide_chars() {
        let line = parse(&"x".repeat(50), BASE);
        assert_eq!(wrap(&line, 20).len(), 3);
        let cjk = parse(&"漢".repeat(15), BASE);
        for r in wrap(&cjk, 9) {
            assert!(r.iter().map(|c| cw(c.0)).sum::<usize>() <= 9);
        }
    }

    #[test]
    fn wrap_keeps_empty_lines() {
        assert_eq!(wrap(&[], 10).len(), 1);
    }

    #[test]
    fn wrap_drops_trailing_padding_that_does_not_fit() {
        let line = parse(&format!("    - texto{}", " ".repeat(40)), BASE);
        assert_eq!(wrap(&line, 20).len(), 1);
    }

    #[test]
    fn logo_is_rectangular_without_crossings() {
        let l = logo();
        assert_eq!(l.len(), 6);
        let w = width_of(&l[0]);
        assert!(l.iter().all(|r| width_of(r) == w));
        assert!(l.iter().all(|r| !r.contains('╬')));
    }

    #[test]
    fn input_rows_puts_cursor_after_wrapped_text() {
        let buf: Vec<char> = "abcdef".chars().collect();
        let (rows, r, c) = input_rows(&buf, 6, 3);
        assert_eq!(rows.len(), 3);
        assert_eq!((r, c), (2, 0));
        let (_, r, c) = input_rows(&buf, 3, 3);
        assert_eq!((r, c), (1, 0));
        let nl: Vec<char> = "ab\ncd".chars().collect();
        let (rows, r, c) = input_rows(&nl, 2, 10);
        assert_eq!(rows.len(), 2);
        assert_eq!((r, c), (0, 2));
    }

    #[test]
    fn frames_fill_every_size_without_overflow() {
        for (w, h) in [
            (200, 56),
            (160, 45),
            (120, 32),
            (100, 30),
            (80, 24),
            (60, 18),
            (40, 12),
            (30, 8),
        ] {
            let mut ui = sample_ui();
            let (g, cursor) = frame(&mut ui, &status(), w, h, 1234);
            assert_eq!(g.c.len(), w * h);
            for y in 0..h {
                let cols: usize = (0..w)
                    .map(|x| {
                        if g.c[y * w + x].ch == CONT {
                            0
                        } else {
                            cw(g.c[y * w + x].ch).max(1)
                        }
                    })
                    .sum();
                assert_eq!(cols, w, "fila {y} de {w}x{h}");
            }
            if let Some((x, y)) = cursor {
                assert!(x < w && y < h);
            }
        }
    }

    #[test]
    fn la_intro_no_desborda_y_se_puede_saltar() {
        for (w, h) in [(200, 56), (120, 32), (80, 24), (60, 18), (40, 12)] {
            let mut ui = Ui::new("C:\\Users\\User".to_string());
            let (g, cursor) = frame(&mut ui, &status(), w, h, 1234);
            assert_eq!(g.c.len(), w * h);
            for y in 0..h {
                let cols: usize = (0..w)
                    .map(|x| {
                        if g.c[y * w + x].ch == CONT {
                            0
                        } else {
                            cw(g.c[y * w + x].ch).max(1)
                        }
                    })
                    .sum();
                assert_eq!(cols, w, "fila {y} de {w}x{h}");
            }
            assert!(cursor.is_none());
            // tras la intro, el mismo tamaño renderiza la interfaz completa
            ui.intro_done = true;
            let (g2, _) = frame(&mut ui, &status(), w, h, 1234);
            assert_eq!(g2.c.len(), w * h);
        }
    }

    #[test]
    fn scroll_is_clamped_and_stable() {
        let mut ui = sample_ui();
        ui.log_w = 60;
        for i in 0..200 {
            ui.push(parse(&format!("linea {i}"), BASE), None, None);
        }
        ui.scroll = 10;
        ui.push(parse("nueva", BASE), None, None);
        assert_eq!(ui.scroll, 11);
        ui.scroll = usize::MAX / 2;
        let (rows, total) = viewport(&mut ui, 60, 20, &[]);
        assert_eq!(rows.len(), 20);
        assert_eq!(ui.scroll, total - 20);
    }

    #[test]
    fn tool_tags_follow_their_id() {
        let mut ui = sample_ui();
        ui.push(parse("x", BASE), Some(Tag::Run), Some("z"));
        if let Some(e) = ui.entry_mut("z") {
            e.tag = Some(Tag::Ok);
        }
        assert_eq!(ui.entries.last().and_then(|e| e.tag), Some(Tag::Ok));
        assert!(ui.entry_mut("nadie").is_none());
    }

    #[test]
    fn old_entries_are_dropped_but_ids_stay_valid() {
        let mut ui = sample_ui();
        ui.push(parse("viejo", BASE), Some(Tag::Run), Some("old"));
        for _ in 0..MAX_ENTRIES {
            ui.push(parse("relleno", BASE), None, None);
        }
        ui.push(parse("nuevo", BASE), Some(Tag::Run), Some("new"));
        assert!(ui.entries.len() <= MAX_ENTRIES);
        assert!(ui.entry_mut("old").is_none());
        assert!(ui.entry_mut("new").is_some());
    }

    #[test]
    fn cancel_request_recognizes_direct_commands() {
        assert!(cancel_request("cancela el turno actual"));
        assert!(cancel_request("detén lo que estás haciendo"));
        assert!(cancel_request("interrumpe"));
        assert!(cancel_request("stop"));
        assert!(!cancel_request("no canceles todavía"));
        assert!(!cancel_request("continúa con la tarea"));
    }

    /// Unico test que usa el estado global: teclado -> respuestas que espera main.rs.
    #[test]
    fn keys_answer_what_main_is_waiting_for() {
        use crossterm::event::KeyEventState;
        let k = |code: KeyCode| KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        *lock() = Some(Ui::new(String::new()));

        let (tx, rx) = mpsc::channel();
        with(|ui| ui.want_line = Some(tx));
        for c in "hola".chars() {
            key(k(KeyCode::Char(c)));
        }
        key(k(KeyCode::Left));
        key(k(KeyCode::Char('X')));
        key(k(KeyCode::Enter));
        assert_eq!(rx.try_recv().ok().flatten().as_deref(), Some("holXa"));
        assert_eq!(with(|ui| ui.buf.len()), Some(0));

        let (tx, rx) = mpsc::channel();
        with(|ui| {
            ui.ask = Some(Ask {
                title: "bash".into(),
                detail: Vec::new(),
                tx,
            })
        });
        key(k(KeyCode::Char('x')));
        assert!(
            rx.try_recv().is_err(),
            "una tecla que no es s/t/n no responde"
        );
        key(k(KeyCode::Char('T')));
        assert_eq!(rx.try_recv().ok(), Some('t'));

        let (tx, rx) = mpsc::channel();
        with(|ui| {
            ui.pick = Some(Pick {
                title: "m".into(),
                items: vec!["a".into(), "b".into(), "c".into()],
                current: 0,
                sel: 0,
                tx,
            })
        });
        key(k(KeyCode::Up));
        key(k(KeyCode::Enter));
        assert_eq!(rx.try_recv().ok(), Some(Some(2)));

        with(|ui| ui.busy = Some(Instant::now()));
        ESC.store(false, Ordering::SeqCst);
        key(k(KeyCode::Esc));
        assert!(take_esc());
        assert!(!take_esc(), "Esc se consume una sola vez");

        while take_queued().is_some() {}
        with(|ui| {
            ui.busy = Some(Instant::now());
            ui.buf = "instruccion normal".chars().collect();
            ui.cur = ui.buf.len();
        });
        ESC.store(false, Ordering::SeqCst);
        key(k(KeyCode::Enter));
        assert!(
            take_esc(),
            "una instrucción normal debe cancelar el turno activo"
        );
        assert_eq!(take_queued().as_deref(), Some("instruccion normal"));
        *lock() = None;
    }

    /// Vuelca un cuadro de ejemplo: texto plano en HUD_PREVIEW y celdas con color en HUD_PREVIEW.cells
    /// para revisarlo como imagen. cargo test hud_preview -- --ignored
    #[test]
    #[ignore]
    fn hud_preview() {
        let path = std::env::var("HUD_PREVIEW").unwrap_or_else(|_| "hud_preview.txt".to_string());
        let (w, h) = std::env::var("HUD_SIZE")
            .ok()
            .and_then(|s| {
                s.split_once('x')
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            })
            .unwrap_or((160usize, 45usize));
        let mut ui = sample_ui();
        // HUD_MANY: lista larga y subagentes para revisar el desplazamiento del lateral.
        if std::env::var("HUD_MANY").is_ok() {
            ui.subs = (1..=6)
                .map(|i| crate::subagent::SubInfo {
                    id: format!("sub-{i}"),
                    name: format!("rol-{i}"),
                    kind: "general".to_string(),
                    model: "claude-sonnet-5.5".to_string(),
                    status: match i % 3 {
                        0 => "corriendo".to_string(),
                        1 => "listo".to_string(),
                        _ => "detenido".to_string(),
                    },
                    started: 0,
                    task: format!("tarea {i} de prueba"),
                })
                .collect();
            ui.subs_at = Instant::now();
            ui.sub_act.insert(
                "sub-3".to_string(),
                "\u{25b8} edit src/hud.rs \u{b7} +42 -7".to_string(),
            );
            ui.sub_act.insert(
                "sub-6".to_string(),
                "\u{25b8} bash cargo test \u{b7} 145 ok".to_string(),
            );
        }
        if let Ok(v) = std::env::var("HUD_SCROLL") {
            if let Some((a, b)) = v.split_once(',') {
                ui.todo_scroll = a.parse().unwrap_or(0);
                ui.agents_scroll = b.parse().unwrap_or(0);
            }
        }
        if std::env::var("HUD_DIFF").is_ok() {
            let body: String = (1..=1745)
                .map(|i| {
                    if i == 1740 {
                        "    let mut classic = env::var_os(\"REAL_CLASSIC\").is_some();\n"
                            .to_string()
                    } else {
                        format!("    linea {i};\n")
                    }
                })
                .collect();
            let path = std::env::temp_dir().join("real_hud_diff_main.rs");
            std::fs::write(&path, body).unwrap();
            let input = serde_json::json!({
                "path": path.display().to_string(),
                "old_text": "    let mut classic = env::var_os(\"REAL_CLASSIC\").is_some();\n",
                "new_text": "    // Con JARVIS_DEBUG el stderr de kiro-cli pisaria la pantalla completa.\n    let mut classic = env::var_os(\"REAL_CLASSIC\").is_some() || env::var_os(\"JARVIS_DEBUG\").is_some();\n"
            });
            ui.entries.clear();
            ui.push(parse("  \x1b[38;2;156;132;72m[16:40:12.031]\x1b[0m \x1b[1;38;2;255;204;64m[EDICI\u{d3}N]\x1b[0m \x1b[1;38;2;255;240;200mjarvis/edit\x1b[0m", BASE), Some(Tag::Ok), Some("d"));
            for l in crate::view::summary("jarvis/edit", &input) {
                ui.push(parse(&l, BASE), None, None);
            }
            let _ = std::fs::remove_file(&path);
        }
        if std::env::var("HUD_PICK").is_ok() {
            let (tx, _rx) = mpsc::channel();
            ui.pick = Some(Pick {
                title: "Elegir modelo".to_string(),
                items: vec![
                    "claude-opus-5.5".into(),
                    "claude-sonnet-5.5".into(),
                    "auto".into(),
                ],
                current: 0,
                sel: 1,
                tx,
            });
        }
        if std::env::var("HUD_ASK").is_ok() {
            let (tx, _rx) = mpsc::channel();
            ui.ask = Some(Ask {
                title: "jarvis/bash".to_string(),
                detail: vec![parse("$ cargo build --release", st(DIM))],
                tx,
            });
        }
        let mut st = status();
        if std::env::var("HUD_MANY").is_ok() {
            st.todos = (1..=12)
                .map(|i| {
                    (
                        format!("tarea {i} del plan largo"),
                        match i {
                            1..=4 => "completed",
                            5 => "in_progress",
                            _ => "pending",
                        }
                        .to_string(),
                    )
                })
                .collect();
        }
        let (g, _) = frame(&mut ui, &st, w, h, 1234);
        let text: Vec<String> = (0..g.h).map(|y| g.plain(y)).collect();
        std::fs::write(&path, text.join("\n")).unwrap();
        let mut cells = String::new();
        for y in 0..g.h {
            let bg_row = if y % 2 == 0 { BG } else { BG2 };
            for x in 0..g.w {
                let c = g.c[y * g.w + x];
                let b = c.st.bg.unwrap_or(bg_row);
                let _ = write!(
                    cells,
                    "{:x},{:02x}{:02x}{:02x},{:02x}{:02x}{:02x},{};",
                    c.ch as u32,
                    c.st.fg.0,
                    c.st.fg.1,
                    c.st.fg.2,
                    b.0,
                    b.1,
                    b.2,
                    u8::from(c.st.bold)
                );
            }
            cells.push('\n');
        }
        std::fs::write(format!("{path}.cells"), cells).unwrap();
    }
}
