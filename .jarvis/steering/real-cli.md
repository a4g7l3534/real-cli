---
inclusion: always
---
# Real-Cli (binario real, crate jarvis-code)

- Esta carpeta no tiene git. El historial son las copias src/<archivo>.rs.bakN: antes de tocar un archivo de src deja una con el siguiente N libre y no borres ninguna sin que lo pida el usuario.
- Tras cambiar src, desde la raiz: `cargo test` y `cargo build --release`. Filtra la salida a test result, FAILED, warning y error.
- `real` en el PATH es C:\Users\User\.jarvis\bin\real.cmd: copia target\release\real.exe a real-compactnow.exe y arranca la copia, asi el build de release no choca con sesiones abiertas. La sesion en curso sigue con el binario con el que arranco y los cambios se ven en la siguiente.
- dist\real.exe es la copia que se reparte junto con dist\INSTALAR-con-IA.txt. Solo se actualiza si el usuario lo pide.
- referencias/ es codigo de otros proyectos (opencode, pi) para consultar: no se compila ni se edita, y sus AGENTS.md solo rigen dentro de esa carpeta.
- El [check] que sale tras write, edit y read viene de src/check.rs. JARVIS_NOCHECK lo apaga.
- Esta carpeta es la del propio cliente, asi que .jarvis y los src/*.rs.bakN son legitimos aqui. En proyectos ajenos, el estado va en ~/.jarvis/estado/<clave>/ y la sesion no deja .jarvis, codemode-store.json, odd/tasks, reports ni notas. `real limpiar [carpeta]` lista ese residuo y `--aplicar` lo borra.
- research-200/ es la investigacion de estilo: 200 extractos con fuente y URL en 10 archivos. SINTESIS.md tiene las 20 reglas deducidas y research-200/08.md y 09.md recogen lo que la evidencia descarta (la forma no prueba autoria; los detectores de codigo generado rinden ~50%). Esas 20 reglas entraron al prompt como style::HUMANO.
- El corpus completo viaja dentro del exe: assets.rs embebe research-200/*.md y la skill estilo-humano; la herramienta `estilo` (archivo SINTESIS o 01..10) los devuelve en cualquier proyecto. research-200/ en disco se conserva como fuente editable: si se cambia, hay que recompilar para que el exe lleve la version nueva.
