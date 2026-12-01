//! Rechazos del filtro de seguridad del modelo (stop_reason "refusal") tal como llegan por ACP.
//!
//! Comportamiento de Kiro medido en kiro-cli 3.5.0 (KAS 0.66.119):
//! - Con modelo de respaldo, el backend manda el aviso del rechazo ("The model cannot continue
//!   this conversation...") como texto normal del asistente, sin marca y sin salto de linea.
//!   Despues llega un `session_info_update` con `_meta.kiro.kind == "model_fallback"` y el turno
//!   sigue con el modelo de respaldo. Con `scope: "session"` Kiro deja la sesion fijada en ese
//!   modelo (por ejemplo claude-opus-5.5 -> claude-opus-4.8) hasta que se elija otro.
//! - Sin modelo de respaldo, el turno acaba con stopReason "refusal" y un `agent_message_chunk`
//!   que lleva `_meta.kiro.refusal`, con un texto pensado para los comandos de kiro-cli
//!   (/model, /rewind, /chat new) que Real no tiene.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Cambio de modelo que Kiro hizo en mitad de un turno.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    pub from: String,
    pub to: Option<String>,
    /// true si Kiro deja toda la sesion en el modelo de respaldo; false si solo este turno.
    pub whole_session: bool,
    /// true si el motivo fue un rechazo del filtro; false si el modelo no estaba disponible.
    pub refusal: bool,
    /// El cambio fue en una subtarea interna de Kiro, no en la conversacion principal.
    pub subtask: bool,
}

/// Rechazo sin respaldo: el turno termina sin respuesta.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Refusal {
    pub category: Option<String>,
    pub explanation: Option<String>,
}

/// Lee un `session/update` de tipo `model_fallback`. Cualquier otro update devuelve None.
pub fn fallback(update: &Value) -> Option<Fallback> {
    if update["sessionUpdate"].as_str() != Some("session_info_update") {
        return None;
    }
    let k = &update["_meta"]["kiro"];
    if k["kind"].as_str() != Some("model_fallback") {
        return None;
    }
    let from = k["from"].as_str().filter(|s| !s.is_empty())?.to_string();
    Some(Fallback {
        to: k["to"].as_str().filter(|s| !s.is_empty()).map(String::from),
        whole_session: k["scope"].as_str() == Some("session"),
        refusal: k["trigger"].as_str() == Some("refusal"),
        subtask: k["agentSubtaskId"].as_str().is_some_and(|s| !s.is_empty()),
        from,
    })
}

/// Lee el `agent_message_chunk` con el que Kiro cierra un turno rechazado sin respaldo.
pub fn terminal(update: &Value) -> Option<Refusal> {
    if update["sessionUpdate"].as_str() != Some("agent_message_chunk") {
        return None;
    }
    let r = &update["_meta"]["kiro"]["refusal"];
    if !r.is_object() {
        return None;
    }
    let text = |key: &str| {
        r[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    Some(Refusal {
        category: text("category"),
        explanation: text("explanation"),
    })
}

/// Variantes vistas del aviso: "The model cannot continue this conversation." y "The selected
/// model cannot continue this conversation."; la de KAS es "...couldn't process this request.".
static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)the (?:selected )?model (?:cannot|can't|can not|could not|couldn't) (?:continue this conversation|process this request)",
    )
    .expect("regex del aviso de rechazo")
});

/// Quita el aviso de rechazo del final de `text`, desde su ultima aparicion hasta el final (el
/// aviso es lo ultimo que llega antes del `model_fallback`). Devuelve el texto que queda y si lo
/// encontro. Se usa la ultima aparicion para no tocar texto anterior que cite el aviso.
pub fn strip_notice(text: &str) -> (String, bool) {
    match NOTICE.find_iter(text).last() {
        Some(m) => (text[..m.start()].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// Linea para el usuario sobre un `model_fallback`. `from`, `to` y `back_to` ya vienen con el
/// nombre a mostrar; `back_to` es el modelo al que Real vuelve en el proximo mensaje.
pub fn fallback_line(fb: &Fallback, from: &str, to: Option<&str>, back_to: Option<&str>) -> String {
    let next = match to {
        Some(t) if t != from => format!("sigue con {t}"),
        _ => format!("lo repite con otro modelo de {from}"),
    };
    let scope = match back_to {
        Some(b) => format!(" en este turno; en tu pr\u{f3}ximo mensaje vuelvo a {b}"),
        None if fb.whole_session => " el resto de la sesi\u{f3}n".to_string(),
        None => " en este turno".to_string(),
    };
    if fb.refusal {
        format!("el filtro de seguridad de {from} cort\u{f3} la respuesta; Kiro {next}{scope}")
    } else {
        format!("{from} no est\u{e1} disponible ahora; Kiro {next}{scope}")
    }
}

/// Linea para el usuario cuando el turno termina rechazado y Kiro no tenia respaldo.
pub fn terminal_line(r: &Refusal, model: &str) -> String {
    let mut why = String::from("filtro de seguridad del modelo");
    if let Some(c) = &r.category {
        why.push_str(&format!(", categor\u{ed}a {c}"));
    }
    let mut s = format!(
        "{model} rechaz\u{f3} la petici\u{f3}n ({why}) y Kiro no ten\u{ed}a modelo de respaldo. Cambia de modelo con F2, reformula el mensaje o empieza otra sesi\u{f3}n con /new"
    );
    if let Some(e) = &r.explanation {
        s.push_str(&format!(". Motivo: {e}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KIRO_NOTICE: &str = "The model cannot continue this conversation. Please try again, or rewind the conversation to an earlier point and try a different approach.";

    fn fallback_update(scope: &str, trigger: &str, from: &str, to: &str) -> Value {
        json!({
            "sessionUpdate": "session_info_update",
            "_meta": { "kiro": { "kind": "model_fallback", "from": from, "to": to, "scope": scope, "trigger": trigger } }
        })
    }

    #[test]
    fn reads_the_session_fallback_kiro_sends_after_an_opus_refusal() {
        let fb = fallback(&fallback_update(
            "session",
            "refusal",
            "claude-opus-5.5",
            "claude-opus-4.8",
        ));
        assert_eq!(
            fb,
            Some(Fallback {
                from: "claude-opus-5.5".into(),
                to: Some("claude-opus-4.8".into()),
                whole_session: true,
                refusal: true,
                subtask: false,
            })
        );
    }

    #[test]
    fn ignores_other_session_info_updates_and_malformed_fallbacks() {
        let turn_end = json!({ "sessionUpdate": "session_info_update", "_meta": { "kiro": { "turnEnd": { "stopReason": "end_turn" } } } });
        assert_eq!(fallback(&turn_end), None);
        let chunk =
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "hola" } });
        assert_eq!(fallback(&chunk), None);
        let no_from = json!({ "sessionUpdate": "session_info_update", "_meta": { "kiro": { "kind": "model_fallback", "from": "" } } });
        assert_eq!(fallback(&no_from), None);
        assert_eq!(fallback(&Value::Null), None);
    }

    #[test]
    fn marks_turn_scope_availability_and_subtasks() {
        let fb = fallback(&fallback_update("turn", "availability", "auto", "auto")).unwrap();
        assert!(!fb.whole_session);
        assert!(!fb.refusal);
        let mut sub = fallback_update("turn", "refusal", "auto", "auto");
        sub["_meta"]["kiro"]["agentSubtaskId"] = json!("sub-1");
        assert!(fallback(&sub).unwrap().subtask);
    }

    #[test]
    fn strips_the_notice_glued_to_the_pending_line_and_keeps_earlier_text() {
        assert_eq!(strip_notice(KIRO_NOTICE), (String::new(), true));
        let glued = format!("Voy a crear la malla {KIRO_NOTICE}");
        assert_eq!(
            strip_notice(&glued),
            ("Voy a crear la malla ".to_string(), true)
        );
        let selected = "The selected model cannot continue this conversation. Please select a different model, or start a new conversation.";
        assert_eq!(strip_notice(selected), (String::new(), true));
    }

    #[test]
    fn strip_keeps_text_without_notice_and_cuts_only_the_last_one() {
        let plain = "Blender 5.3 confirmado, escena vac\u{ed}a.";
        assert_eq!(strip_notice(plain), (plain.to_string(), false));
        let quoted = format!("Kiro dice \"{KIRO_NOTICE}\" cuando falla.\n{KIRO_NOTICE}");
        let (kept, found) = strip_notice(&quoted);
        assert!(found);
        assert_eq!(kept, format!("Kiro dice \"{KIRO_NOTICE}\" cuando falla.\n"));
    }

    #[test]
    fn reads_the_terminal_refusal_chunk_with_or_without_details() {
        let bare = json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "The selected model couldn't process this request. Try a different model with /model, rewind with /rewind, or start a new session with /chat new." },
            "_meta": { "kiro": { "executionId": "e1", "refusal": {} } }
        });
        assert_eq!(terminal(&bare), Some(Refusal::default()));
        let mut detailed = bare.clone();
        detailed["_meta"]["kiro"]["refusal"] =
            json!({ "category": "cyber", "explanation": " This request was declined. " });
        assert_eq!(
            terminal(&detailed),
            Some(Refusal {
                category: Some("cyber".into()),
                explanation: Some("This request was declined.".into())
            })
        );
        let normal = json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "hola" }, "_meta": { "kiro": { "executionId": "e1" } } });
        assert_eq!(terminal(&normal), None);
    }

    #[test]
    fn fallback_line_says_what_happens_next() {
        let fb = fallback(&fallback_update(
            "session",
            "refusal",
            "claude-opus-5.5",
            "claude-opus-4.8",
        ))
        .unwrap();
        let back = fallback_line(&fb, "Opus 5.5", Some("Opus 4.8"), Some("Opus 5.5"));
        assert!(back.contains("filtro de seguridad de Opus 5.5"), "{back}");
        assert!(back.contains("sigue con Opus 4.8 en este turno"), "{back}");
        assert!(back.contains("vuelvo a Opus 5.5"), "{back}");
        let stays = fallback_line(&fb, "Opus 5.5", Some("Opus 4.8"), None);
        assert!(stays.ends_with("el resto de la sesi\u{f3}n"), "{stays}");
        let auto = fallback(&fallback_update("turn", "refusal", "auto", "auto")).unwrap();
        let line = fallback_line(&auto, "auto", Some("auto"), None);
        assert!(
            line.contains("lo repite con otro modelo de auto en este turno"),
            "{line}"
        );
        let down = fallback(&fallback_update(
            "turn",
            "availability",
            "claude-opus-5.5",
            "claude-opus-4.8",
        ))
        .unwrap();
        assert!(fallback_line(&down, "Opus 5.5", Some("Opus 4.8"), None)
            .starts_with("Opus 5.5 no est\u{e1} disponible"));
    }

    #[test]
    fn terminal_line_points_to_real_commands_and_shows_the_reason() {
        let r = Refusal {
            category: Some("cyber".into()),
            explanation: Some("Declined.".into()),
        };
        let line = terminal_line(&r, "Opus 5.5");
        assert!(line.contains("categor\u{ed}a cyber"), "{line}");
        assert!(line.contains("F2") && line.contains("/new"), "{line}");
        assert!(line.ends_with("Motivo: Declined."), "{line}");
        assert!(!line.contains("/rewind") && !line.contains("/chat new"));
    }
}
