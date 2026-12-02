# Real CLI

CLI interactivo de IA para programar. Es un cliente ACP: habla con Kiro, Claude, Codex, Gemini,
OpenCode y otros motores, y les da sus propias herramientas (leer, editar, bash, subagentes,
cadenas, equipo, codemode) a través de un servidor MCP que va dentro del mismo ejecutable.

## Compilar

```sh
cargo build --release      # deja el binario en target/release/real
cargo test
```

Hace falta Rust estable. La carpeta `.jarvis/` del repositorio contiene los agentes, skills y
cadenas que se incrustan en el binario. En Windows, si existen `.jarvis/bin/rg.exe` y
`.jarvis/bin/fd.exe` al compilar, también se incrustan y se extraen a `~/.jarvis/bin`; si no
están (o en Linux y macOS) se usan los `rg` y `fd` del PATH.

## Aplicación de escritorio (Tauri)

`desktop/` convierte Real CLI en una aplicación nativa de ventana con **Tauri 2** (Rust + webview
del sistema: sin Chromium incrustado, sin Node residente, sin framework de JS), siguiendo la
arquitectura y el layout de [PandaCode](https://github.com/aicodeking/pandacode) (lo usan como
referencia abierta; Real CLI no es un fork, es el mismo agente en una ventana).

Layout (mismo espíritu que pandacode):

```
desktop/
  index.html            # UI (Vite)
  src/styles.css        # estilos
  src/main.ts           # frontend (TypeScript estricto, marked + DOMPurify)
  src-tauri/
    Cargo.toml          # crate Tauri 2
    tauri.conf.json
    capabilities/       # permisos de la ventana (core:default)
    src/main.rs         # backend: spawn del motor + ACP por stdio, comandos Tauri
    icons/              # icono generado (destello dorado sobre carbón)
```

Requiere Rust estable y **Node ≥ 20**. En Linux hacen falta las dependencias de
[Tauri](https://tauri.app/start/prerequisites/) (webkit2gtk 4.1 …); en Windows, WebView2 (ya viene
con Windows 10/11).

```sh
cd desktop
npm ci
npm run desktop       # ventana en modo desarrollo (vite + tauri dev)
npm run package       # binario instalable con "tauri build"
```

Por defecto lanza `kiro-cli acp`. Para probar con el agente falso incluido:

```sh
REAL_ACP_CMD="python3 scripts/fake-acp-agent.py" npm run desktop
```

| Variable | Efecto |
|---|---|
| `REAL_ACP_CMD` | Comando del motor ACP (defecto `kiro-cli acp`) |
| `REAL_CLI_BIN` | Binario de Real CLI usado como servidor MCP (defecto `real`) |
| `REAL_DESKTOP_CWD` | Proyecto que abre la sesión (defecto: el cwd) |
| `REAL_DESKTOP_TOOLS=0` | Sesión sin las herramientas jarvis (MCP) |
| `REAL_DESKTOP_AUTO_ALLOW=1` | Permite las herramientas sin preguntar (por defecto se rechazan) |
| `REAL_STATUS_FILE` | Ruta del `status.json` que muestra el panel de estado |

El backend Rust hace `initialize` + `session/new` (NDJSON-RPC por stdio) con las herramientas
jarvis del propio CLI como servidor MCP (`real --mcp <cwd>`), igual que la TUI; los
`session/update` del motor se reenvían al frontend como eventos Tauri (`acp:chunk`,
`acp:thought`, `acp:tool`, `acp:usage`, `acp:permission`, `acp:done`, `acp:error`,
`acp:disconnected`) y los comandos (`acp_send`, `acp_cancel`, `agents_list`, `status_read`,
`app_info`…) alimentan la UI. Los permisos de herramienta **se deniegan por defecto** y, al
responder, se elige una opción real de las que ofrece el motor (por `kind`), nunca un id inventado.
El panel lateral muestra el estado del agente (`~/.jarvis/status.json`: idle/busy/asking, detalle
y antigüedad) y los subagentes vivos (`~/.jarvis/subagents/*.json`).

Nota honesta: la verificación la hace CI (`cargo check` en `src-tauri/` y `tsc` + `vite build` en
la UI). Ni el sandbox ni CI tienen entorno gráfico, así que el ajuste visual fino queda para tu
máquina; si algo se ve raro, repórtalo y se pule.

## Uso

```sh
real                    # modo interactivo (pantalla completa; --classic para la interfaz en línea)
real "tu tarea"         # ejecuta una tarea y termina
real login [motor]      # inicia sesión en un motor
real --motores          # lista los motores disponibles
real --version          # muestra la version
real compartir [carpeta]  # comparte el proyecto por MCP con token
real limpiar [carpeta]    # lista el residuo de sesion que dejo la IA; --aplicar lo borra, --todos barre los proyectos ya visitados
real --tool estilo '{}'   # lee el corpus de estilo embebido: SINTESIS, o archivo 01..10
real --help
```

**Pantalla completa.** Al arrancar, el logo «REAL CLI» se revela con un barrido dorado, una banda de
brillo lo cruza y aparecen el lema, la versión y el motor; cualquier tecla salta la intro (dura ~2,2 s
como mucho; `REAL_INTRO=0` la desactiva). Dentro: cabecera con el logo y un separador vertical antes
del estado, registro del orquestador al centro, panel lateral (plegado con F4), barra de estado y una
caja de entrada cuyo borde respira mientras el agente trabaja. El panel ACTIVIDAD muestra una **cinta
fluida** cuando no hay tareas (curva fina de doble seno con una cresta brillante que la recorre,
~8 fps) en vez de puntos muertos; título de ventana con la versión; paneles con esquinas redondeadas; barra de teclas estilo
«keycap»; título del registro «▍ REGISTRO» y chips minimalistas; enlace ACP en acento teal. El
placeholder rota pistas en reposo («clic en un agente para chatear», «/rewind deshace el último
turno»…).

## Subagentes

Un subagente es una sesión nueva del motor, con su propio contexto y su propio chat, que hace
una tarea y devuelve solo su informe final. El modelo los lanza solo con la herramienta
`subagent`; tú también puedes con `/sub <agente> <tarea>`.

| Forma | Llamada | Qué hace |
|---|---|---|
| Una tarea | `{"agent":"explore","prompt":"..."}` | Corre hasta terminar y devuelve el informe |
| Lote en paralelo | `{"tasks":[{"agent":"explore","prompt":"..."},{"agent":"general","prompt":"..."}]}` | Todas a la vez; la respuesta trae todos los informes en orden |
| Segundo plano | `{"agent":"general","prompt":"...","background":true}` | Devuelve el id al momento; el resultado llega solo al terminar |

Acciones: `{"action":"wait","ids":[...]}` espera a varios de segundo plano (sin `ids`, a todos),
`collect` recoge uno, `list` muestra el estado, `files` dice quién tiene cada archivo ahora mismo,
`stop` para uno (`"id":"todos"` para todos) y la herramienta `message` escribe a uno de segundo
plano, que responde con el mismo contexto.

### Equipo: nombres, ámbitos y archivos

Cada tarea acepta dos campos más:

| Campo | Ejemplo | Qué hace |
|---|---|---|
| `name` | `"backend"` | Nombre de rol: el panel AGENTES y `/agents` muestran ese nombre en vez del id, y `message` puede escribirle por él |
| `scope` | `["src/api/**","tests/api"]` | Rutas que ese agente puede escribir. Fuera de ellas `write` y `edit` se niegan |

El reparto es lo que evita que dos agentes se pisen:

- **Un archivo, un dueño.** `write` y `edit` reclaman la ruta antes de tocarla
  (`~/.jarvis/claims/`). Si otro agente la tiene, la llamada falla y dice quién es y desde cuándo,
  en vez de sobrescribir su trabajo. El reclamo se suelta al terminar el agente, al pararlo o por
  caducidad (15 minutos).
- **Ámbito de escritura.** El orquestador le da a cada tarea las rutas que le tocan; escribir
  fuera de ellas falla aunque el archivo esté libre. Así el reparto no depende de que el modelo se
  acuerde: lo impone la herramienta.
- **Aviso al equipo.** Si el usuario escribe al orquestador mientras los agentes trabajan, el
  mensaje se guarda y se le entrega al terminar el paso en curso, y la instrucción nueva se
  reenvía en el acto a cada subagente vivo, que la aplica a su parte sin repetir lo hecho.
- **Nombres para hablar.** `message {"to":"backend"}` llega al agente llamado `backend`; antes
  sólo valía el id.
- **El registro es del orquestador.** La salida de los subagentes ya no inunda el registro: cada
  uno deja su última actividad en su fila del panel AGENTES y su chat completo se abre al pulsarla
  (o con `/agents`). Con el chat de un subagente abierto puedes escribir y pulsar **Enter** para
  hablar con ese agente en el acto (Esc vuelve al registro; `q` cierra solo con el buffer vacío);
  lo que envíes llega a su buzón y lo aplica al terminar su paso en curso. El razonamiento del
  modelo se pinta en su propio bloque, debajo del registro.

El panel AGENTES sólo aparece mientras hay agentes trabajando: al arrancar (sin agentes) no ocupa
sitio y el lateral queda para el trabajo del orquestador.

Tipos de agente: `explore` y `review` (solo lectura), `general` (edita y ejecuta) y los definidos
en `.jarvis/agents/<nombre>.md` (con `readonly: true` en la cabecera para los de solo lectura).

Garantías:

- **Paralelo de verdad.** El servidor MCP atiende cada llamada lenta en su hilo, y `Promise.all`
  dentro de codemode ya no hace cola. Límite: `JARVIS_SUB_MAX` agentes a la vez (8).
- **Segundo plano robusto.** Cada agente de segundo plano es un proceso propio
  (`real --subagent-run <id>`): sobrevive a que el motor reinicie el servidor MCP o a que termine
  el script que lo lanzó, y se cierra solo si su Real desaparece.
- **Entrega automática.** El resultado se entrega al orquestador aunque no escribas nada; en
  `real "tarea"` se espera a los que sigan trabajando antes de salir.
- **Sesiones aisladas.** Dos ventanas de Real no ven ni paran los agentes de la otra.
- **Parar y cancelar.** `stop`, `/agents stop` y Esc (cancelación de la llamada) cortan el agente
  en menos de un segundo, también mientras está escribiendo, y matan su árbol de procesos.
- **Diagnóstico.** Si el motor se cae, el error incluye su stderr; si no arranca se reintenta una
  vez; si termina sin informe se le pide; se avisa si el turno se cortó por límite de tokens o si
  el motor no aceptó el modelo pedido.

Comandos: `/agents` (tipos y estado), `/agents stop <id|todos>`, `/agents limpiar`,
`/sub <agente> <tarea>`, `/msg <id|lider|todos> <texto>`, `/subconf` (modelo y pensamiento por
agente), `/submodelo`, `/orquestador`, `/chain`, `/equipo`.

Variables: `JARVIS_SUB_MAX`, `JARVIS_SUB_TIMEOUT` (600 s), `JARVIS_SUB_IDLE` (600 s),
`JARVIS_SUB_TURNS` (12), `JARVIS_SUB_MCP=0` (los subagentes no reciben los servidores de
`.jarvis/mcp.json`), `JARVIS_MAX_HOPS` (3), `REAL_BG_WAIT` (1800 s).

## Cambiar la configuración sin reiniciar la sesión

El servidor MCP que va dentro de `real` es el único que ve el motor, y se encarga de lo demás:
conecta los servidores de `.jarvis/mcp.json` por dentro y los expone como
`mcp__<servidor>__<herramienta>`, igual que ya hacía `codemode`. Así la sesión sigue viva y la
conversación no se pierde:

- **`mcp.json`** (global, del proyecto o de un power): un vigilante lo mira cada segundo; al
  cambiar, reconecta los servidores, rehace su lista y avisa al motor con
  `notifications/tools/list_changed`. Añadir, quitar o renombrar un servidor entra al momento.
- **`skills/`, `agents/`, `steering/`, `AGENTS.md`**: el vigilante marca el cambio y el siguiente
  mensaje ya se compone con el contexto nuevo (las skills y los agentes se leen del disco en cada
  llamada). En pantalla aparece `↻ configuración recargada sin reiniciar`.
- **Modo orquestador** (`/orquestador` o un perfil): la lista de herramientas se ajusta sola. El
  agente deja de ver `read`, `write`, `edit`, `bash`, `glob`, `grep`… y se queda con `subagent`,
  `message`, `chain`, `todo`, `think`, `codemode` y el equipo; el motor recibe el aviso y el agente
  se entera sin reiniciar ni que nadie se lo diga. Al salir del modo vuelven todas.
- **Orquestador tipo gentle-shell**: coordina y no implementa, conserva las lecturas para enrutar y
  el git, reparte por unidades de comportamiento con `scope`, y recibe los informes acotados (16 KB,
  cabeza + aviso + final) sin sondear a los agentes.
- **Delegar no bloquea**: en modo orquestador (y dentro de un script de `codemode`) los subagentes
  se lanzan en segundo plano y devuelven su id al momento; el informe llega solo al orquestador
  cuando el agente termina. `collect` y `wait` dentro de un script tampoco esperan salvo que se lo
  pidan. Mientras el agente trabaja, `/msg` y
  `/agents stop` se atienden en el acto, y desde el chat del agente (clic en su fila o `/agents`)
  escribes y pulsas Enter para escribirle sin tocar al orquestador.
- **Esc** corta de verdad: el motor cancela su turno y, además, una marca por sesión hace que los
  comandos, scripts y subagentes en marcha se paren en el acto. Antes un `codemode` o un `bash`
  largo seguía corriendo y la sesión se quedaba ocupada sin poder hablar con el agente.

`REAL_MCP_DIRECT=1` vuelve al comportamiento antiguo (los servidores de `mcp.json` se los pasa al
motor al abrir la sesión, sin recarga en caliente).

## Checkpoints por turno (/rewind)

Antes de que las herramientas `write` y `edit` pisen un archivo, se guarda su contenido previo en
`~/.jarvis/checkpoints/<proyecto>/` junto con una marca por turno. `/rewind` sin argumentos deshace
todos los cambios de archivos del ultimo turno; `/rewind <n>` deshace los ultimos n turnos (1-20) y
`/rewind lista` muestra las marcas recientes con su antigüedad. El propio `/rewind` guarda el estado
previo al deshacer bajo la marca "antes de /rewind", asi que otro `/rewind` lo revierte entero.

Limites, igual que en Claude Code: solo cubre lo que escriben `write` y `edit` (un `rm` por bash o un
borrado hecho fuera del agente no se puede deshacer aqui), los archivos de mas de 2 MiB no se copian y
el journal se poda solo (300 instantaneas, 64 MiB, 30 dias por proyecto). `REAL_CHECKPOINTS=0` apaga
los checkpoints. Para todo lo demas esta git.

## Estado para barras de tmux/waybar

Cada turno y cada permiso actualizan `~/.jarvis/status.json` con `{state, detail, pid, cwd, ts}`
(`state`: `idle`, `busy` o `asking`). Es atomico (temporal + rename) y cualquier herramienta de la
terminal puede leerlo; `REAL_STATUS=0` lo apaga y `REAL_STATUS_FILE=/ruta` cambia la ruta.

## Probar sin un motor real

El motor `custom` acepta cualquier comando ACP, así que el agente de mentira de `scripts/fake-acp-agent.py` sirve para probar
los subagentes de principio a fin:

```sh
REAL_BACKEND=custom REAL_ACP_CMD="python3 scripts/fake-acp-agent.py" \
  real --tool subagent '{"tasks":[{"agent":"explore","prompt":"a"},{"agent":"review","prompt":"b"}]}'
```

`real --tool <herramienta> '<json>'` ejecuta cualquier herramienta del servidor MCP desde la terminal.

## Investigación

- `research-500/` reúne 500 extractos con URL sobre los agentes y harnesses de la terminal
  (opencode, Pi, gentle-shell, PandaCode, Gemini CLI, Codex CLI, Claude Code, Aider, Crush, Goose,
  Kilo Code, OpenHands, Vibe). `research-500/SINTESIS.md` los deduplica en 20 reglas con lo que se
  aplicó en v0.2.0 y lo que queda en roadmap (LSP, repo map, response-style packs, hooks con matchers).
- `research-200/` es la reconstrucción del corpus de estilo (ver `research-200/SINTESIS.md`).
- **v0.3.0** adopta de [PandaCode](https://github.com/aicodeking/pandacode) el estado `review`
  en la lista de tareas (terminado sin verificar: bloquea como `pending` hasta cerrarse con
  evidencia), y de [free-pi-cli](https://github.com/dennisonbertram/free-pi-cli) el CI con
  permisos mínimos y el comentario automático del extracto del log cuando los tests fallan.
  Lo demás cruzado con los cuatro repos ya existía (plan de solo lectura y `Tab` estilo
  opencode, flujo ODD estilo gentle-shell, aislamiento de config en `~/.jarvis`); el detalle
  está en `CAMBIOS.md` §15. En **v0.4.0** (§16) el modo orquestador full delegation permite
  hablar con cada agente desde su chat (Enter envía sin tocar al orquestador).

## Desarrollo y verificación

El proyecto sigue un flujo de exploración, implementación acotada y verificación proporcional,
similar al enfoque ODD de [gentle-shell](https://github.com/Gentleman-Programming/gentle-shell):
el orquestador conserva la decisión y la verificación, mientras los escritores reciben una unidad
de comportamiento y un `scope` explícito. Las configuraciones persistentes se escriben mediante
reemplazo atómico para que una interrupción no deje un JSON a medias.

Antes de entregar cambios, ejecuta:

```sh
cargo fmt --all -- --check
cargo check --all-targets
cargo test --all
cargo build --release
```

El mismo conjunto corre en `.github/workflows/ci.yml` para cada pull request y push a las ramas
principales, junto con el trabajo del escritorio: `desktop-web` (`npm ci` + `tsc` + `vite build`)
y `desktop-rust` (`cargo check` de `src-tauri/` con las dependencias de sistema de Tauri). Si Rust no está instalado, usa el toolchain estable recomendado por
[rustup](https://rustup.rs/).
