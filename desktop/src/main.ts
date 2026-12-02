/* Real CLI — frontend (TypeScript, sin framework, webview del sistema).
   Toda la lógica de agente vive en el backend Rust (ACP sobre stdio).
   Arquitectura y stack basados en PandaCode (github.com/aicodeking/pandacode). */
import './styles.css';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { marked } from 'marked';
import DOMPurify from 'dompurify';

const inTauri = '__TAURI_INTERNALS__' in window;

interface AppInfo {
  version: string;
  project: string;
  engine: string;
}
interface StatusFile {
  state?: string;
  detail?: string;
  ts?: number;
}
interface AgentInfo {
  id?: string;
  name?: string;
  kind?: string;
  model?: string;
  status?: string;
  task?: string;
  started?: number;
}
interface ToolUpdate {
  toolCallId?: string;
  id?: string;
  title?: string;
  rawInput?: unknown;
  status?: string;
}
interface PermPayload {
  method?: string;
  allowed?: boolean;
  tool?: string;
}

const $ = <T extends HTMLElement>(sel: string): T => {
  const el = document.querySelector(sel);
  if (!el) throw new Error('falta elemento ' + sel);
  return el as T;
};

const messages = $<HTMLDivElement>('#messages');
const input = $<HTMLTextAreaElement>('#input');
const sendBtn = $<HTMLButtonElement>('#sendBtn');
const cancelBtn = $<HTMLButtonElement>('#cancelBtn');
const toastEl = $<HTMLDivElement>('#toast');
const permNote = $<HTMLDivElement>('#permNote');
const connBadge = $<HTMLDivElement>('#connBadge');
const connText = $<HTMLSpanElement>('#connText');

let busy = false;
let currentBubble: HTMLDivElement | null = null; // bubble del agente en streaming
let currentThought: HTMLDivElement | null = null; // cuerpo de pensamiento colapsable
let toastTimer: number | undefined;
let permNoteTimer: number | undefined;

/* ── utilidades ─────────────────────────────────────────── */
const esc = (s: unknown): string =>
  String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c] ?? c);

function toast(msg: string): void {
  toastEl.textContent = msg;
  toastEl.hidden = false;
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    toastEl.hidden = true;
  }, 4200);
}

function scrollDown(): void {
  messages.scrollTop = messages.scrollHeight;
}

function hideWelcome(): void {
  messages.querySelector('.welcome')?.remove();
}

/* markdown real (marked) saneado con DOMPurify — como PandaCode, no regex artesanal */
function renderMd(text: string): string {
  const html = marked.parse(text, { async: false }) as string;
  return DOMPurify.sanitize(html);
}

/* ── construcción de mensajes ───────────────────────────── */
function addUserMsg(text: string): void {
  hideWelcome();
  const d = document.createElement('div');
  d.className = 'msg user';
  d.innerHTML = '<div class="bubble">' + esc(text) + '</div>';
  messages.appendChild(d);
  scrollDown();
}

function agentBubble(): HTMLDivElement {
  if (currentBubble) return currentBubble;
  hideWelcome();
  const d = document.createElement('div');
  d.className = 'msg agent';
  d.innerHTML = '<div class="bubble"></div>';
  messages.appendChild(d);
  currentBubble = d.querySelector('.bubble');
  if (!currentBubble) throw new Error('bubble no creado');
  currentBubble.dataset.raw = '';
  return currentBubble;
}

function thoughtBody(): HTMLDivElement {
  if (currentThought) return currentThought;
  const d = document.createElement('details');
  d.className = 'thought';
  d.innerHTML = '<summary>Pensamiento</summary><div class="thought-body"></div>';
  messages.appendChild(d);
  currentThought = d.querySelector('.thought-body');
  if (!currentThought) throw new Error('thought-body no creado');
  currentThought.dataset.raw = '';
  return currentThought;
}

function addTool(u: ToolUpdate): void {
  hideWelcome();
  const id = String(u.toolCallId ?? u.id ?? 't-' + Date.now());
  const title = String(u.title ?? (u.rawInput ? JSON.stringify(u.rawInput) : 'herramienta'));
  let row = messages.querySelector<HTMLDivElement>('[data-tool-id="' + CSS.escape(id) + '"]');
  if (!row) {
    row = document.createElement('div');
    row.className = 'tool';
    row.dataset.toolId = id;
    row.innerHTML =
      '<svg class="tool-ic" width="13" height="13" viewBox="0 0 16 16" aria-hidden="true">' +
      '<path d="M9.2 2.4a4.5 4.5 0 0 0-5.7 5.7L1.6 10a1.8 1.8 0 1 0 2.5 2.5l1.9-1.9a4.5 4.5 0 0 0 5.7-5.7L8.9 8.7 7.3 7l2.8-2.8z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/></svg>' +
      '<span class="tool-title"></span><span class="tool-status">en curso</span>';
    messages.appendChild(row);
  }
  const titleEl = row.querySelector('.tool-title');
  if (titleEl) titleEl.textContent = title;
  const st = String(u.status ?? '');
  if (st) {
    row.dataset.status = st;
    const stEl = row.querySelector('.tool-status');
    if (stEl) {
      stEl.textContent =
        st === 'completed' ? 'completada' : st === 'failed' ? 'fallida' : st === 'in_progress' ? 'en curso' : st;
    }
  }
  scrollDown();
}

function addNotice(text: string, isErr: boolean): void {
  hideWelcome();
  const d = document.createElement('div');
  d.className = 'notice' + (isErr ? ' err' : '');
  d.textContent = text;
  messages.appendChild(d);
  scrollDown();
}

const TYPING =
  '<div class="typing" aria-hidden="true"><span></span><span></span><span></span></div>';
function showTyping(): void {
  removeTyping();
  const d = document.createElement('div');
  d.className = 'msg agent typing-row';
  d.innerHTML = '<div class="bubble">' + TYPING + '</div>';
  messages.appendChild(d);
  scrollDown();
}
function removeTyping(): void {
  messages.querySelectorAll('.typing-row').forEach((n) => n.remove());
}

function setBusy(b: boolean): void {
  busy = b;
  sendBtn.disabled = b;
  cancelBtn.disabled = !b;
  setConn(b ? 'busy' : 'idle', b ? 'Trabajando…' : 'Listo');
}

function setConn(state: 'idle' | 'busy' | 'ok' | 'err', text: string): void {
  connBadge.dataset.state = state;
  connText.textContent = text;
}

/* ── envío ─────────────────────────────────────────────── */
function send(): void {
  const text = input.value.trim();
  if (!text || busy) return;
  addUserMsg(text);
  input.value = '';
  autogrow();
  currentBubble = null;
  currentThought = null;
  showTyping();
  setBusy(true);
  invoke<void>('acp_send', { text }).catch((e: unknown) => {
    removeTyping();
    addNotice(String(e), true);
    setBusy(false);
  });
}

function autogrow(): void {
  input.style.height = 'auto';
  input.style.height = Math.min(input.scrollHeight, 180) + 'px';
}

input.addEventListener('input', autogrow);
input.addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    send();
  } else if (e.key === 'Escape' && busy) {
    e.preventDefault();
    invoke<void>('acp_cancel').catch(() => {});
  }
});
sendBtn.addEventListener('click', send);
cancelBtn.addEventListener('click', () => invoke<void>('acp_cancel').catch(() => {}));
$('#clearBtn').addEventListener('click', () => {
  messages.innerHTML = '';
  currentBubble = null;
  currentThought = null;
  showWelcome();
});
$<HTMLInputElement>('#autoAllow').addEventListener('change', (e) => {
  const checked = (e.target as HTMLInputElement).checked;
  invoke<void>('set_auto_allow', { allow: checked }).catch(() => {});
  if (checked) toast('Las herramientas se permitirán sin preguntar en esta sesión');
});

/* ── eventos del motor (ACP) ───────────────────────────── */
interface ChunkPayload {
  text?: string;
}

function wireEngineEvents(): void {
  void listen<ChunkPayload>('acp:chunk', (e) => {
    removeTyping();
    const b = agentBubble();
    b.dataset.raw = (b.dataset.raw ?? '') + (e.payload.text ?? '');
    b.innerHTML = renderMd(b.dataset.raw);
    scrollDown();
  });
  void listen<ChunkPayload>('acp:thought', (e) => {
    const t = thoughtBody();
    t.dataset.raw = (t.dataset.raw ?? '') + (e.payload.text ?? '');
    t.textContent = t.dataset.raw;
    scrollDown();
  });
  void listen<ToolUpdate>('acp:tool', (e) => {
    removeTyping();
    addTool(e.payload ?? {});
  });
  void listen<Record<string, unknown>>('acp:usage', () => {
    /* reservado: uso de contexto */
  });
  void listen<PermPayload>('acp:permission', (e) => {
    const p = e.payload;
    const tool = p.tool ? ' «' + p.tool + '»' : '';
    permNote.textContent = p.allowed
      ? 'Permiso concedido por política:' + tool
      : 'Permiso rechazado (política por defecto):' + tool + ' — activa «Permitir herramientas» para aceptarlo';
    permNote.hidden = false;
    window.clearTimeout(permNoteTimer);
    permNoteTimer = window.setTimeout(() => {
      permNote.hidden = true;
    }, 6000);
  });
  void listen('acp:done', () => {
    removeTyping();
    currentBubble = null;
    currentThought = null;
    setBusy(false);
    setConn('ok', 'Listo');
  });
  void listen<{ message?: string }>('acp:error', (e) => {
    removeTyping();
    addNotice(e.payload.message ?? 'Error del motor', true);
    currentBubble = null;
    currentThought = null;
    setBusy(false);
    setConn('err', 'Error del motor');
  });
  void listen('acp:disconnected', () => {
    removeTyping();
    addNotice('El motor ACP se detuvo. El próximo envío lo reiniciará.', true);
    setBusy(false);
    setConn('err', 'Motor detenido');
  });
}

/* ── bienvenida ─────────────────────────────────────────── */
const QUICK = [
  'Resume el estado del repositorio',
  'Ejecuta los tests y corrige lo que falle',
  '¿Qué cambió en el PR abierto?',
];
function showWelcome(): void {
  const d = document.createElement('div');
  d.className = 'welcome';
  d.innerHTML =
    '<svg class="mark" viewBox="0 0 48 48" aria-hidden="true"><rect x="2" y="2" width="44" height="44" rx="12" fill="#171710" stroke="#e3c56b" stroke-width="1.6"/><text x="24" y="33.5" text-anchor="middle" font-family="Georgia, serif" font-size="26" font-weight="700" fill="#e3c56b">R</text></svg>' +
    '<h1>¿Qué construimos hoy?</h1>' +
    '<p>El mismo agente de <strong>real&nbsp;cli</strong>, con sus herramientas jarvis (MCP) y sus subagentes, en una ventana de escritorio. El motor ACP arranca con el primer mensaje.</p>' +
    '<div class="chips">' +
    QUICK.map((q) => '<button class="chip" type="button">' + esc(q) + '</button>').join('') +
    '</div>';
  messages.appendChild(d);
  d.querySelectorAll('.chip').forEach((c) =>
    c.addEventListener('click', () => {
      input.value = c.textContent ?? '';
      autogrow();
      input.focus();
    }),
  );
}

/* ── estado del agente y subagentes (sondeo de ~/.jarvis) ── */
const STATE_MAP: Record<string, { label: string; cls: string }> = {
  idle: { label: 'En espera', cls: 'idle' },
  busy: { label: 'Trabajando', cls: 'busy' },
  asking: { label: 'Permiso pendiente', cls: 'asking' },
};
function fmtAge(ts?: number): string {
  if (!ts) return 'sin datos';
  const s = Math.max(0, Math.floor(Date.now() / 1000 - Number(ts)));
  if (s < 60) return 'hace ' + s + 's';
  const m = Math.floor(s / 60);
  if (m < 60) return 'hace ' + m + 'min';
  return 'hace ' + Math.floor(m / 60) + 'h';
}
async function pollStatus(): Promise<void> {
  try {
    const st = await invoke<StatusFile>('status_read');
    const m = STATE_MAP[st.state ?? ''] ?? { label: String(st.state ?? 'desconocido'), cls: 'idle' };
    $('#stateDot').className = 'state-dot ' + m.cls;
    $('#stateLabel').textContent = m.label;
    const detailEl = $('#stateDetail');
    detailEl.textContent = st.detail ?? '—';
    detailEl.title = st.detail ?? '';
    $('#stateAge').textContent = fmtAge(st.ts);
  } catch {
    /* sin status.json todavía */
  }
}

const STATUS_CLASS = (s?: string): string => {
  const v = String(s ?? '');
  if (/corriendo|running/i.test(v)) return 'corriendo';
  if (/esperando|waiting|paused/i.test(v)) return 'esperando';
  if (/complet|done|ok|finish/i.test(v)) return 'completado';
  if (/error|fail/i.test(v)) return 'error';
  return '';
};
async function pollAgents(): Promise<void> {
  try {
    const agents = await invoke<AgentInfo[]>('agents_list');
    $('#agentCount').textContent = String(agents.length);
    $<HTMLParagraphElement>('#agentsEmpty').style.display = agents.length ? 'none' : '';
    $<HTMLUListElement>('#agentList').innerHTML = agents
      .map((a) => {
        const cls = STATUS_CLASS(a.status);
        const name = String(a.name || a.id || '?');
        const kind = String(a.kind ?? '').toUpperCase();
        const task = String(a.task ?? '').split('\n')[0].slice(0, 140);
        return (
          '<li class="agent"><div class="agent-top"><span class="agent-dot ' + cls + '"></span>' +
          '<span class="agent-name" title="' + esc(a.id ?? '') + '">' + esc(name) + '</span>' +
          (kind ? '<span class="agent-kind">' + esc(kind) + '</span>' : '') +
          '</div>' +
          (task ? '<div class="agent-task">' + esc(task) + '</div>' : '') +
          (a.model ? '<div class="agent-model">' + esc(a.model) + ' · ' + esc(a.status ?? '') + '</div>' : '') +
          '</li>'
        );
      })
      .join('');
  } catch {
    /* directorio aún sin subagentes */
  }
}

/* ── arranque ───────────────────────────────────────────── */
async function boot(): Promise<void> {
  showWelcome();
  autogrow();
  if (!inTauri) {
    toast('Vista previa sin Tauri: los comandos del agente están deshabilitados');
    return;
  }
  wireEngineEvents();
  try {
    const info = await invoke<AppInfo>('app_info');
    $('#appVersion').textContent = 'v' + info.version;
    $('#engineName').textContent = info.engine;
    const pathEl = $('#projectPath');
    pathEl.textContent = info.project;
    pathEl.title = info.project;
    $('#cwdShort').textContent = info.project;
  } catch (e) {
    toast(String(e));
  }
  void pollStatus();
  void pollAgents();
  window.setInterval(() => void pollStatus(), 2000);
  window.setInterval(() => void pollAgents(), 2000);
}
void boot();
