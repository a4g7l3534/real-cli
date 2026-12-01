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
