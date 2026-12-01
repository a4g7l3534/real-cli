// Memoria persistente en engram (https://github.com/Gentleman-Programming/engram).
//
// Antes de que la autocompactacion cambie a una sesion nueva, el resumen completo se guarda en
// engram con su herramienta `mem_session_summary`. Asi lo que habia en el contexto sobrevive al
// cambio de sesion y la siguiente puede recuperarlo con mem_search / mem_context.
//
// Se habla MCP por stdio (`engram mcp`), no CLI: el resumen puede pasar de 32k caracteres y no
// cabe en una linea de comandos de Windows. Si engram no esta instalado, la compactacion sigue.
use crate::mcpc;
use serde_json::{json, Value};
use std::env;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(25);

/// Binario a usar: ENGRAM_BIN manda; si no, `engram` del PATH.
fn binary() -> String {
    env::var("ENGRAM_BIN")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "engram".to_string())
}

/// Copia que deja el lanzador en ~/.jarvis/bin. Cubre el caso de `real` arrancado desde una GUI,
/// donde el PATH no incluye esa carpeta.
fn launcher_binary() -> Option<String> {
    let home = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .ok()
        .filter(|h| !h.trim().is_empty())?;
    let path = Path::new(&home)
        .join(".jarvis")
        .join("bin")
        .join("engram.exe");
    path.is_file().then(|| path.display().to_string())
}

fn works(cmd: &str) -> bool {
    Command::new(cmd)
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Resuelve el binario una sola vez: ENGRAM_BIN / PATH y, si no aparece, ~/.jarvis/bin/engram.exe.
fn resolve() -> Option<String> {
    static FOUND: OnceLock<Option<String>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let first = binary();
            if works(&first) {
                return Some(first);
            }
            let alt = launcher_binary()?;
            works(&alt).then_some(alt)
        })
        .clone()
}

/// Comprueba una sola vez que engram existe (`engram version`) para no intentar el MCP en cada
/// compactacion cuando no esta instalado.
pub fn available() -> bool {
    resolve().is_some()
}

/// Configuracion MCP de engram: servidor HTTP si ENGRAM_URL esta puesto, si no `engram mcp` por stdio.
fn config() -> Value {
    if let Some(url) = env::var("ENGRAM_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        return json!({ "url": url });
    }
    json!({ "command": resolve().unwrap_or_else(binary), "args": ["mcp"] })
}

/// Habla MCP con engram y devuelve el texto de respuesta de la herramienta.
fn call(tool: &str, args: Value) -> Result<String, String> {
    if !available() {
        return Err(format!(
            "no encontre el binario engram ({}); instala engram o define ENGRAM_BIN",
            binary()
        ));
    }
    let mut client = mcpc::Client::connect("engram", &config())?;
    let res = client.call(tool, &args, TIMEOUT)?;
    mcpc::content_text(&res)
}

/// Guarda el resumen como `mem_session_summary` en el proyecto que engram detecta desde el cwd.
/// Devuelve el texto de confirmacion de engram o el motivo del fallo.
pub fn save_summary(summary: &str) -> Result<String, String> {
    if summary.trim().is_empty() {
        return Err("el resumen esta vacio".to_string());
    }
    call("mem_session_summary", json!({ "content": summary }))
}

/// Guarda una observacion normal (`mem_save`). `kind`: decision, bugfix, discovery, manual...
pub fn save_observation(title: &str, content: &str, kind: &str) -> Result<String, String> {
    if title.trim().is_empty() {
        return Err("falta el titulo de la observacion".to_string());
    }
    if content.trim().is_empty() {
        return Err("la observacion esta vacia".to_string());
    }
    call(
        "mem_save",
        json!({ "title": title, "content": content, "type": kind }),
    )
}

/// Guarda varias observaciones con una sola conexion MCP (el historial va en varias partes porque
/// engram trunca cada observacion a 50 KB). Devuelve cuantas se guardaron.
pub fn save_observations(items: &[(String, String)], kind: &str) -> Result<usize, String> {
    if items.is_empty() {
        return Ok(0);
    }
    if !available() {
        return Err(format!(
            "no encontre el binario engram ({}); instala engram o define ENGRAM_BIN",
            binary()
        ));
    }
    let mut client = mcpc::Client::connect("engram", &config())?;
    let mut saved = 0usize;
    for (title, content) in items {
        let res = client.call(
            "mem_save",
            &json!({ "title": title, "content": content, "type": kind }),
            TIMEOUT,
        )?;
        mcpc::content_text(&res)?;
        saved += 1;
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_summary_is_rejected_without_spawning_engram() {
        assert!(save_summary("   \n\t ").is_err());
    }

    #[test]
    fn binary_defaults_to_engram_and_honours_the_override() {
        env::remove_var("ENGRAM_BIN");
        assert_eq!(binary(), "engram");
        env::set_var("ENGRAM_BIN", "  C:\\tools\\engram.exe  ");
        assert_eq!(binary(), "C:\\tools\\engram.exe");
        env::set_var("ENGRAM_BIN", "   ");
        assert_eq!(binary(), "engram");
        env::remove_var("ENGRAM_BIN");
    }

    #[test]
    fn empty_observation_is_rejected_without_spawning_engram() {
        assert!(save_observation("", "algo", "manual").is_err());
        assert!(save_observation("titulo", "   ", "manual").is_err());
        assert_eq!(save_observations(&[], "manual").unwrap(), 0);
    }

    /// Habla con un engram de verdad. Se ejecuta a mano con ENGRAM_BIN (y ENGRAM_DATA_DIR para no
    /// tocar la memoria real del usuario):
    ///   ENGRAM_BIN=... ENGRAM_DATA_DIR=... cargo test --release -- --ignored engram
    #[test]
    #[ignore = "necesita un binario de engram; usa ENGRAM_BIN"]
    fn saves_a_summary_and_a_checkpoint_with_a_real_engram() {
        if env::var_os("ENGRAM_BIN").is_none() {
            return;
        }
        let got = save_summary(
            "## Goal\nComprobar que Real CLI guarda el resumen en engram antes de compactar.\n\n## Accomplished\n- \u{2705} prueba de integracion\n",
        )
        .expect("engram debe aceptar mem_session_summary");
        assert!(
            !got.trim().is_empty(),
            "engram devolvio una respuesta vacia"
        );
        let got = save_observation(
            "Real CLI: checkpoint antes de compactar (prueba)",
            "## Goal\nCheckpoint de prueba antes de que el contexto llegue al limite.\n",
            "manual",
        )
        .expect("engram debe aceptar mem_save");
        assert!(
            !got.trim().is_empty(),
            "engram devolvio una respuesta vacia"
        );
        // Tamano real de las partes del historial: engram trunca a 50 KB, se mandan a 45 KB.
        let big = "a".repeat(90_000);
        let parts: Vec<(String, String)> = crate::chunks_by_bytes(&big, 45_000)
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    format!("Real CLI: historial de prueba (parte {}/2)", i + 1),
                    p,
                )
            })
            .collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            save_observations(&parts, "manual").expect("engram debe guardar varias partes"),
            2
        );
    }
}
