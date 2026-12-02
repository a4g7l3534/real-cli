# Cambios de esta versión

## 0. Persistencia y verificación de entrega

- `~/.jarvis/profiles.json` ahora se guarda en un temporal del mismo directorio y se reemplaza con `rename`, evitando que un cierre durante la escritura deje la configuración truncada.
- Se añadió `.github/workflows/ci.yml` con formato, compilación, pruebas y build de release sobre Rust estable.
- README documenta el ciclo de verificación y la relación con el enfoque ODD de gentle-shell.

## 1. Al cambiar a orquestador, el agente se entera solo (sin reiniciar)

- En modo orquestador el servidor MCP ya no le muestra al agente las herramientas que no puede usar (`read`, `write`, `edit`, `bash`, `glob`, `grep`, `webfetch`, `harness`, `desktop`…): se queda con `subagent`, `message`, `chain`, `todo`, `think`, `codemode` y las del equipo.
- El servidor vigila la marca del modo y avisa al motor con `notifications/tools/list_changed`: el cambio entra al instante, sin reiniciar y sin que nadie se lo tenga que decir.
- El perfil de arranque y `/orquestador` usan la misma marca, así que da igual cómo se active.

## 2. Servidor local de configuración: mcp, skills y agentes sin reiniciar

- Los servidores de `.jarvis/mcp.json` ya no se le pasan al motor al abrir la sesión: los conecta el propio servidor local de Real y los expone como `mcp__<servidor>__<herramienta>`.
- Un vigilante mira `mcp.json` (global, del proyecto y de los powers): al cambiar, reconecta los servidores, rehace la lista y avisa con `tools/list_changed`. Añadir, quitar o tocar un servidor entra en el acto, con la conversación intacta.
- `skills/`, `agents/`, `steering/` y `AGENTS.md` se detectan igual: el siguiente mensaje ya se compone con lo nuevo y en pantalla sale `↻ configuración recargada sin reiniciar`.
- `REAL_MCP_DIRECT=1` devuelve el comportamiento anterior.

## 3. Esc corta de verdad (sesiones atascadas)

- Al pulsar Esc se escribe una marca por sesión; los comandos, scripts de codemode y subagentes en marcha la miran cada 30 ms y se paran en el acto (se mata el árbol de procesos).
- Un `codemode` tiene un tope duro de 900 s (antes podía quedarse 1800 s con la sesión ocupada).
- La marca se retira al terminar el turno, al empezar el siguiente y al arrancar, para que no corte trabajo nuevo.

## 4. Delegar ya no bloquea el turno

- Dentro de un script de `codemode`, `tools.subagent` ya no espera: lanza el agente (o el lote) y devuelve los ids al momento. El informe llega solo entre turnos.
- `collect` y `wait` dentro de un script tampoco esperan por defecto (`wait:0`): devuelven el estado y lo último que hizo el agente. Fuera de un script siguen como antes (60 s y 300 s). Quien quiera esperar de verdad puede pedirlo con `wait` o `background:false`.
- Los comandos siguen diciendo lo mismo en los dos modos: lo único que cambia es que ya no se quedan colgados dentro de un script.

## 5. Hablar con los subagentes mientras el turno está ocupado

- Mientras el agente trabaja, `/msg <agente> <texto>` y `/agents stop <id|todos>` se atienden al momento en vez de esperar en la cola al orquestador.
- El resto de mensajes sigue entrando en la cola, como antes.

## 6. Errores sueltos que se veían en el registro

- `bash` acepta también `cmd`, `script`, `comando`, `run` o `input` como nombre del comando, y si no viene ninguno el error dice qué campos llegaron.
- Un id de subagente de una sesión anterior ya no tumba el script ni la espera: `collect`, `wait` y `stop` avisan y siguen con los demás agentes.

## 7. En modo orquestador toda tarea se lanza en segundo plano

- Cualquier llamada a `subagent` (también dentro de `codemode`) devuelve el id al momento, sin esperar al agente, y el turno sigue libre para hablar contigo.
- Cuando el agente termina, su informe se entrega al orquestador automáticamente como mensaje entre turnos.
- Si de verdad quieres esperar en ese mismo turno, sigue estando `wait` explícito o `"background": false`.
- Comprobado con el motor de mentira del repo: lanzamiento en orquestador devuelve el id, el agente escribe `notify` + `result.txt`, y el aviso queda pendiente para el turno siguiente.

## 8. El orquestador, siguiendo gentle-shell

Se toma el modelo de `Gentleman-Programming/gentle-shell` (su *full delegation mode*):

- **Coordina, no implementa**: toda mutación del repo va a un escritor acotado; el orquestador conserva autorizar, explorar para enrutar, decidir, preguntar, llevar la lista, commitear, verificar y reportar.
- **Lecturas para enrutar**: antes se le ocultaban también `read`, `glob`, `grep` y ahora las tiene, con presupuesto; lo grande va a `explore`.
- **Reglas de reparto**: un escritor por unidad de comportamiento, con `scope` explícito; dos escritores nunca comparten archivo.
- **Entrega de informes**: el informe entra acotado al contexto y el texto completo queda en el fichero del resultado.
- **Nunca esperar ni sondear**: los lanzamientos vuelven con el id y los informes llegan solos.
- **Síntesis corta**: decisión, resultado y siguiente acción; la lista de tareas solo para trabajo grande.

## 9. Cleanup determinista y persistencia atómica

- `Acp::drop` y las rutas `terminal/kill`, `terminal/release` y `terminal/wait_for_exit` ahora usan `terminate_child`, que evita matar de nuevo un proceso ya terminado y siempre hace `wait` para recolectarlo.
- La escritura de `~/.jarvis/autocompact` usa temporal en el mismo directorio y `rename`, con fallback compatible y limpieza del temporal.
- Se añadieron pruebas deterministas para la escritura atómica y para detener/recolectar un proceso activo.
- Se conservaron los 20 extractos técnicos, sus fuentes y la síntesis en `research-20/` para que las decisiones sean auditables.

## 10. La sesion no deja residuo en el proyecto

- El prompt de cualquier sesion (src/style.rs: RESIDUO y HUELLA) prohibe el estado del cliente dentro del proyecto, los documentos de planificacion, los volcados de prompts, los registros de build y las firmas de IA en el texto. HUELLA aclara lo contrario de una deteccion por estilo: estructura limpia, muchos tests y pocos comentarios tambien son de una persona, asi que el agente no empeora el codigo para parecer casero, no reescribe el historial de git y nombra los tests por el comportamiento, no por la frase de un documento de requisitos.
- El estado del cliente vive fuera: `~/.jarvis/estado/<clave>/` guarda el store de codemode y los informes de las cadenas, y el documento ODD va a `~/.jarvis/odd/`. El store viejo de un proyecto se migra y se retira.
- `real limpiar [carpeta]` (src/limpiar.rs) lista .jarvis, .kiro, odd/tasks, reports de cadenas, codemode-store.json, firmas de IA y documentos de planificacion. `--aplicar` borra lo que es estado de la sesion; los documentos y las firmas solo se avisan. `--todos` recorre los proyectos registrados por el cliente.
- Tras write, edit y read, `[check]` avisa cuando la ruta o el texto escrito deja ese rastro.
- Al abrir sesion en cualquier carpeta, el cliente se anota en `~/.jarvis/estado/proyectos.tsv` y siembra `~/.jarvis/steering/residuo.md`, asi la regla vale en todos los proyectos y no solo en este.

## 11. Las reglas de escritura salen de 200 extractos con fuente

- `research-200/` reúne 200 extractos (10 archivos, 20 cada uno) sobre cómo nombra, comenta, commitea, prueba, refactoriza, redacta y documenta una persona, cada uno con fuente y URL: estudios de identificadores (Hofmeister, Schankin, Lawrie, Zhang, Ribeiro), guías de Google y Stack Overflow, Chris Beams y Erlang/OTP para commits, Fowler para refactor, Orwell y plainlanguage.gov para prosa, Diátaxis para documentación.
- `research-200/SINTESIS.md` deduplica esos 200 en 20 reglas y separa lo que la evidencia descarta: la estilometría atribuye autores con muestras de referencia (94-98% en su corpus) y los detectores de código generado fallan (≈50%, mejor F1 82,55, frágiles ante el prompt).
- Esas 20 reglas entran al prompt como `style::HUMANO`: palabras completas del dominio en los nombres (19% y 14% según los estudios), comentarios que no repiten el código, commits en imperativo bajo 50 caracteres con el porqué en el cuerpo, un test por comportamiento nombrado por el comportamiento, pasos pequeños sin diseño especulativo, prosa llana con ejemplo concreto y documentación por tipo.
- Nada del prompt pide "parecer humano": pide escribir para el lector. Un test nuevo (`ext::tests::el_contexto_lleva_las_reglas_de_escritura`) comprueba que RESIDUO, HUELLA y HUMANO llegan al contexto del agente.

## 12. El corpus de estilo viaja de fábrica

- `assets.rs` embebe `research-200/*.md` (200 extractos) y la skill `estilo-humano`; el exe pasó de 14.073.344 a 14.183.936 bytes por esos recursos.
- Herramienta nueva `estilo` (`archivo`: SINTESIS o 01..10; `lista:true`): devuelve el material embebido en cualquier proyecto, sin depender de `research-200/` en disco. Es de solo lectura y el orquestador la conserva.
- La skill `estilo-humano` lista las 20 reglas y aparece en el contexto de la sesión junto a las otras tres skills embebidas.
- `style::HUMANO` nombra las dos vías (`estilo` y la skill) para que el agente consulte la evidencia cuando la regla no alcance.

## Comprobado en esta versión

`cargo test` dejo 162 pruebas en verde y 2 ignoradas. `cargo build --release` termino sin avisos. `real limpiar` se probo sobre un proyecto de prueba (detecta y borra .jarvis, avisa de plan.md, tasks-aceptacion.md y build-*.log) y sobre este repo (marca .pi-build.log, research-20/ y research-200/ sin borrarlos). `real --tool estilo` se probo desde la raiz y desde %TEMP%, sin research-200/ en disco, y devolvio SINTESIS y los diez archivos.

## 13. research-200 estaba perdido: el repo no compilaba en un clon limpio

- `src/assets.rs` embebe `research-200/SINTESIS.md` y `research-200/01..10.md` con `include_str!`, pero esos archivos nunca se versionaron (solo existe `.jarvis/skills/estilo-humano/SKILL.md`). Cualquier clon limpio fallaba en compilación.
- Reconstrucción honesta, sin extractos literales fingidos: `research-200/SINTESIS.md` (las 20 reglas documentadas por `.jarvis/skills/estilo-humano/SKILL.md` + lo que CAMBIOS.md §9–§12 documenta como descartado) y `01..10.md` (10 temas × 20 entradas = 200). Las fuentes se nombran como las conserva CAMBIOS.md (Hofmeister, Schankin, Lawrie, Zhang, Ribeiro; Google Style Guides; Stack Overflow; Chris Beams; Erlang/OTP; Fowler; Orwell; plainlanguage.gov; Diátaxis), sin inventar URLs ni citas.
- La herramienta `estilo` y la skill `estilo-humano` siguen apuntando a los mismos nombres de archivo: el exe compila y el corpus viaja igual. El aviso de reconstrucción está en la cabecera de cada archivo reconstruido.

## 14. research-500 (500 extractos de agentes de terminal) + /rewind + status.json + --version

- **research-500/** · 10 archivos × 50 = 500 extractos con URL sobre opencode, Pi, gentle-shell, PandaCode, Gemini CLI, Codex CLI, Claude Code, Aider, Crush, Goose, Kilo Code, OpenHands y Vibe (consulta 2026-12-01). No son citas literales: cada extracto es una síntesis con fuente enlazada. `research-500/SINTESIS.md` deduplica a 20 reglas, separa aplicado (v0.2.0) de roadmap (LSP, repo map, response-style packs, hooks con matchers, /uso, allow-for-session) y documenta qué se descartó y por qué (auto-commit, popups en lecturas, forks).
- **`/rewind [n]`** · checkpoints de archivos por turno, la red de seguridad de Claude Code (100 snapshots/30 días) y Gemini CLI (shadow git) adaptada a Real CLI. Antes de que `write`/`edit` pisen un archivo se guarda su contenido previo en `~/.jarvis/checkpoints/<proyecto>/` con una marca por turno; `/rewind` deshace el último turno, `/rewind <n>` los últimos n (1–20), `/rewind lista` muestra las marcas. El estado previo al propio `/rewind` queda bajo la marca "antes de /rewind": otro `/rewind` lo revierte entero (en Claude Code el undo consume los snapshots; aquí no se pierden). Journal reescrito con temporal + rename, poda automática (300 instantáneas, 64 MiB, 30 días), archivos > 2 MiB excluidos, `REAL_CHECKPOINTS=0` apaga.
- **`~/.jarvis/status.json`** · el "universal agent-status file" de gentle-shell v4.7.0, esquema mínimo: `{state: idle|busy|asking, detail, pid, cwd, ts}`. Escritura atómica, `REAL_STATUS=0` apaga, `REAL_STATUS_FILE` cambia la ruta. Barras de tmux/waybar/Polybar pueden leerlo sin tocar el código de Real CLI.
- **`real --version` / `-V`**.
- Versión **0.2.0**. Las subrutas `--mcp`, `--subagent-run`, `--tool` e interactiva no cambian; los subagentes no tocan status.json (el ciclo `--subagent-run` se intercepta antes).

## Verificado en esta versión (2026-12-01)

- No se pudo ejecutar cargo en este entorno (sin toolchain de Rust instalado y sin acceso a crates.io): la compilación, los tests y `cargo fmt` los corre CI (`.github/workflows/ci.yml`) en cada PR/push.
- Comprobaciones hechas aquí y por escrito: recuento `grep -cE '^[0-9]+\.'` exacto (500/500 en research-500, 200/200 reconstruidos), balance de llaves/paréntesis en los archivos nuevos, relectura manual de todo el diff, y pruebas unitarias nuevas para `snapshot` (restaura contenido previo, borra lo creado, deshace el propio rewind, error sin historia) y `status` (JSON atómico legible).
- Pendiente declarado: `cargo check --all-targets`, `cargo test --all` y `cargo build --release` en CI. Si fallan por fmt, ejecutar `cargo fmt --all` localmente y re-empujar.

## 15. Qué se adoptó de los cuatro repos de referencia (v0.3.0)

Lectura de los README y del layout de los cuatro repos sugeridos (consulta 2026-12-01):
[opencode](https://github.com/anomalyco/opencode),
[gentle-shell](https://github.com/Gentleman-Programming/gentle-shell),
[pandacode](https://github.com/aicodeking/pandacode) y
[free-pi-cli](https://github.com/dennisonbertram/free-pi-cli).

- **PandaCode → estado `review` en la herramienta todo** (su tablero Pending → In progress → Review → Settled). `review` = terminado pero sin verificar: no cuenta como trabajo activo, bloquea la respuesta como `pending` hasta cerrarse y solo pasa a `completed` con evidencia observada (o vuelve a `in_progress` si la revisión lo devuelve). Archivos: `tasklist.rs` (parseo, transiciones, validación, contexto), `mcp.rs` (esquema y `[?]`), `hud.rs` (`◐`), `main.rs` (prompts y ronda de "aún quedan tareas"). Lo demás de su tablero ya existía: perfiles con nombre (`/real:profiles`, como sus conexiones nombradas) y el tablero de equipo con `in_review` (`team.rs`); su "turn-changes review" ya existe aquí como `/rewind`.
- **opencode → build/plan y Tab**: ya existía y se conserva (`--plan`, `PLAN_PROMPT` de solo lectura, `Tab` con el buffer vacío cambia de agente). El intercambio `@general` tampoco faltaba: está en el prompt base. Sin cambios de código.
- **free-pi-cli → CI con `permissions` mínimo y diagnóstico**: `contents: read` arriba; `pull-requests: write` solo para el paso que comenta en el PR el extracto del log cuando fallan los tests (así el nombre del test que rompía dejó de ser invisible). Su aislamiento de config en `~/.free-pi/agent` ya lo tiene Real CLI en `~/.jarvis`; el JWT de free-pi-cli es efímero en sesión, y el token de `real compartir` lo es en memoria: no hay archivos de credenciales en disco a los que aplicar 0600. No existe código que abra URLs (verificado con `grep -rn "xdg-open\|open::\|browser" src/`, sin resultados), así que no hay `safeBrowserUrl` ni escape de metacaracteres que portar.
- **gentle-shell → ODD**: ya existía (`/odd`, `/odd resume <feature>`); la regla de evidencia antes de cerrar se refuerza ahora con el estado `review` del todo. Sin cambios adicionales.
- **Correcciones en el camino**: (1) el test `ext::tests::el_material_de_estilo_viaja_en_el_exe` fallaba en CI con exit 101 porque la aserción esperaba el literal "Las 20 reglas deducidas" y la síntesis reconstruida encabeza con "20 reglas documentadas"; aserción corregida (`ec86211`). (2) `Cargo.lock` seguía en 0.1.4 tras el bump a 0.2.0; alineado (ahora **0.3.0**). (3) `.github/workflows/ci.yml` guarda `test-output.log` con `tee` y, si falla, comenta en el PR las líneas de fallo.
- Versión **0.3.0**.

## Verificado en esta versión (2026-12-01, v0.3.0)

- CI del PR #1: las tiradas `46741225954` y `46741988737` fallaron en `cargo test --all` (exit 101); la anotación del check no nombraba el test. Tras añadir el paso de comentario-diagnóstico, la tirada `46742443773` (commit `ec86211`) quedó **verde**: `cargo check --all-targets`, `cargo test --all` (166 pasaron, 2 ignorados) y `cargo build --release`.
- No se pudo ejecutar cargo en este entorno (sin toolchain de Rust): las garantías de compilación/test de v0.3.0 las da la tirada de CI del commit `96cff67` (run `46743159888`): `cargo check --all-targets`, `cargo test --all` y `cargo build --release`, **verde**.
- Comprobaciones hechas aquí y por escrito: recuentos 500/200, balance de llaves/paréntesis en los archivos tocados, revisión manual del diff completo y tests nuevos para `review` (parseo, transiciones, validación "una sola in_progress aunque haya review").
## 16. Full delegation: hablar con los agentes desde su chat (v0.4.0)

- El modo orquestador full delegation ya existía (`/orquestador`, perfiles `mode: orquestador`, herramientas reducidas a coordinación). Lo que faltaba era hablar con los agentes sin abandonar su vista: el chat de un subagente (clic en su fila del panel AGENTES o `/agents`) era de solo lectura, y escribir mientras el orquestador trabajaba se interpretaba como instrucción para él o se ponía en cola.
- Ahora, con el chat del subagente abierto y texto en el buffer, **Enter se lo envía a ese agente** (`subagent::send_message(id, "lider", texto)`): llega a su buzón y lo aplica al terminar el paso en curso (misma vía urgente que `/msg`, que sigue funcionando también fuera de la vista y con `lider`/`todos`). El envío no espera al turno del orquestador ni lo detiene.
- Dentro de la vista: `esc` vuelve al registro; `q` cierra solo con el buffer vacío (antes `q` cerraba siempre, lo que impedía escribir mensajes que empiezan por q); Re Pág/Av Pág desplazan. La barra de título y el placeholder del input lo anuncian («esc vuelve · Enter envía», «mensaje para <id>»). Un aviso efímero (5 s) confirma entrega o muestra el error (p. ej. agente en primer plano o ya terminado).
- Versión **0.4.0**. Verificación: la hace CI (no hay toolchain local); los cambios son de UI (hud.rs) y docs.
## 17. Interfaz: animación de intro y pistas rotativas (v0.5.0)

- **Intro animada en pantalla completa**: al arrancar, el logo «REAL CLI» se revela de izquierda a derecha con el degradado dorado de la cabecera (0,9 s), una banda de brillo lo cruza al completarse, y después aparecen la línea de acento que crece desde el centro, el lema «EL AGENTE DE CÓDIGO DE LA TERMINAL», la versión con el motor y la pista parpadeante «pulsa una tecla para saltar». Dura como mucho ~2,2 s y **cualquier tecla la salta** (Ctrl+C pasa además al flujo normal para poder cancelar en el acto). `REAL_INTRO=0` la desactiva también en el banner clásico (sin la pausa entre filas). En ventanas estrechas (< el ancho del logo) la intro cae a la marca «REAL CLI» centrada; por debajo de 40x12 se mantiene el aviso de agrandar la ventana.
- **Placeholder rotativo en reposo**: la caja de entrada rota cada 5 s pistas de uso («tareas o / para comandos», «/orquestador y chat con agentes», «clic en un agente del panel», «/rewind deshace el último turno»).
- Implementación: todo el camino clásico queda intacto; la intro vive en el bucle de frames (`draw_intro`), con el reveal por columnas, banda de brillo, línea de acento simétrica y hint parpadeante; `Ui.intro_done` + `handle()` la despachan al primer key. Test nuevo `la_intro_no_desborda_y_se_puede_saltar` (integridad de filas en 5 tamaños + transición a la UI completa); `sample_ui()` fija `intro_done` para ejercitar la UI real.
- Versión **0.5.0**. Verificación: la hace CI (sin toolchain local).
## 18. Rediseño de la pantalla completa (v0.6.0)

Rediseño visual coherente de la interfaz completa (mismo Grid de celdas; nada de HTML):

- **Paneles redondeados**: todas las cajas (registro, cabecera, paneles laterales, sugerencias, modales) usan esquinas `╭ ╮ ╰ ╯` en vez de `┌ ┐ └ ┘`; los laterales del registro y el encabezado acompañan.
- **Cabecera**: separador vertical tenue entre el logo y el bloque de estado; chips de ventana del registro limpios (`─  □  ×` en vez de `[_][□][×]`); título del registro `▍ REGISTRO` (y `▍ chat · <id>` en la vista de agentes); título de la ventana del sistema con la versión (`REAL CLI v0.6.0`).
- **ACTIVIDAD en reposo vive**: `idle_wave` sustituye al campo de puntos cuando no hay tareas — barras suaves (`▁..█`) animadas con una cresta HI que viaja de izquierda a derecha y el rótulo «en espera»; contrasta con el estado de trabajo (candidad de completadas, usadas/total).
- **Caja de entrada**: el borde pulsa (EDGE→HI) mientras el agente está ocupado; en reposo sigue en HI. El placeholder rotativo ya existía (v0.5.0) y se mantiene.
- **Barra de teclas estilo keycap**: ` F1 ` con fondo HI sobre BAR y etiqueta al lado; la tecla activa (ESC con trabajo en curso) en WARN.
- **Acento TEAL** nuevo para el estado ENLACE … ESTABLE (ni verde semáforo ni dorado: "conectado y vivo").
- Paleta de fondo profundizada (BG `13,13,11`) para más contraste sin perder el ámbar de marca.
- Versión **0.6.0**. Verificación: la hace CI (sin toolchain local); el rediseño no toca lógica de entrada, solo dibujo. Riesgo: estilos nuevos no revisados visualmente por el autor (no hay entorno gráfico); si algún glifo degrada en tu terminal, se ajusta en una iteración.
## 19. ACTIVIDAD en reposo: de columnas a cinta fluida (v0.6.1)

- La «onda» de v0.6.0 eran columnas de bloques con bandas horizontales y se repintaba como mucho 1 vez por segundo en reposo: se veía pesada y a saltos.
- Reescrita como **cinta**: una curva fina de doble seno (amplitud ≤ 3 filas, deriva lenta), trazo principal «∙» con cresta HI que viaja y fila vecina «·» para anti-alias, más una línea base apenas visible. Rótulo «en espera» intacto.
- **Repintado fluido**: la condición de redibujado gana `idle_ribbon` — cuando la lista de tareas está vacía el frame se repinta cada ~120 ms (~8 fps) aunque no haya dirty ni trabajo (antes, en reposo forzaba 1 fps). El repintado sigue siendo diferencial por filas y con salida sincronizada (?2026h/l): solo se reescriben las filas que cambian, las mismas 2–3 de la cinta.
- Versión **0.6.1**. Verificación: la hace CI (sin toolchain local).

## 20. Aplicación de escritorio (Tauri 2) basada en PandaCode (v0.7.0)

- **`desktop/` nuevo**: Real CLI como aplicación nativa de ventana. Arquitectura, layout y stack inspirados en [PandaCode](https://github.com/aicodeking/pandacode) (Tauri 2 + Rust + TypeScript plano con Vite + webview del sistema, sin Chromium incrustado): `index.html` + `src/main.ts` + `src/styles.css` (sin framework), crate Tauri en `src-tauri/`. No es un fork de PandaCode: es el mismo agente de Real CLI en una ventana. Crédito a los autores de PandaCode por la arquitectura de referencia.
- **Es el agente de verdad, no un mock**: el backend Rust lanza el motor ACP (`kiro-cli acp`; `REAL_ACP_CMD` para otro, p. ej. el `scripts/fake-acp-agent.py` incluido para probar) y abre sesión con `session/new` incluyendo como servidor MCP las herramientas jarvis del propio CLI (`real --mcp <cwd>`, env `REAL_BACKEND`), el mismo puente que usa la TUI. Los `session/update` del motor se reenvían al frontend como eventos Tauri (`acp:chunk`, `acp:thought`, `acp:tool`, `acp:usage`, `acp:permission`, `acp:done`, `acp:error`, `acp:disconnected`); comandos Tauri: `acp_send`, `acp_cancel`, `engine_alive`, `status_read`, `agents_list`, `project_dir`, `set_auto_allow`, `app_info`.
- **UI profesional**: cabecera con migas «REAL CLI / Sesión» e indicador de conexión, conversación con markdown real (marked + DOMPurify, no regex artesanal) en streaming por fragmentos, pensamiento del motor en bloque colapsable, registro compacto de llamadas a herramienta (en curso/completada/fallida), panel lateral con el proyecto, los **subagentes vivos** (sondeo cada 2 s de `~/.jarvis/subagents/*.json`) y el **estado del agente** desde `~/.jarvis/status.json` (idle/busy/asking, detalle, antigüedad), interruptor «Permitir herramientas» (apagado por defecto), pantalla de bienvenida con acciones rápidas, toasts, `Esc` cancela (`session/cancel`), `Enter` envía y `Shift+Enter` hace salto de línea, foco visible, `prefers-reduced-motion` respetado, icono propio generado (destello dorado sobre carbón; PNG 32/128/256/512 + .ico).
- **El mismo servidor ACP que la TUI**: además de `session/*`, el backend responde `fs/read_text_file` (con `line`/`limit`), `fs/write_text_file` (crea directorios padre), `terminal/create|output|wait_for_exit|kill|release` y `_kiro/terminal/shell_type`, con buffer acotado a 8 MiB y `session/cancel` como flag que aborta `wait_for_exit` — si kiro pide al cliente archivos o terminales, funciona igual que en la terminal. Métodos no soportados responden error JSON-RPC `-32601` (no un `result: null` silencioso).
- **Permisos de herramienta: denegar por defecto**, como debe ser. Cuando el motor pide permiso se elige una opción real de las que ofrece el payload (`kind`: `allow_once`/`allow_always`, `reject_once`/`reject_always`; sin coincidencia, `cancelled`), nunca un `optionId` inventado, y la respuesta ACP envuelve el outcome en `outcome` (doble nivel, calcado del cliente TUI). Verificado de extremo a extremo con `scripts/fake-acp-agent.py`: el agente recibe el rechazo (`permission bash=no grep=no`). El aviso de permiso queda visible en la UI; `REAL_DESKTOP_AUTO_ALLOW=1` o el interruptor lo permiten por sesión.
- **CI**: nuevos trabajos `desktop-web` (`npm ci` + `tsc --noEmit` + `vite build` en `desktop/`) y `desktop-rust` (`cargo check` de `desktop/src-tauri/` con `libwebkit2gtk-4.1-dev` y compañía en Ubuntu). El job `check` de la raíz queda intacto.
- **Gaps y honestidad**: la verificación la hace CI (no hay toolchain de Rust local en el sandbox ni entorno gráfico): la UI compila con TypeScript estricto y Vite, y el crate Tauri pasa `cargo check` en CI (run `46803557157`, verde; hubo que corregir el `terminal/output` con `get_mut` para `try_wait`, doble préstamo en `pump`, iconos PNG en RGBA que Tauri exige, y generar `dist/` antes de cargo). El resultado visual no ha sido revisado por el autor (no hay pantalla); hace falta tu visto bueno en tu máquina. Sin instalador firmado: `npm run package` genera el binario local con `tauri build` (`bundle.active` con categoría `DeveloperTool`). El `Cargo.lock` de `src-tauri/` se genera en CI y no se versiona (las versiones mínimas están fijadas en `Cargo.toml`).
- Versión **0.7.0** en raíz y `desktop/`.
