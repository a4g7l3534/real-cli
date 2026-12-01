use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_ITEMS: usize = 12;
const MAX_CONTENT: usize = 180;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub content: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    generation: u64,
    planned_generation: u64,
    updated_ms: u64,
    items: Vec<Item>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            generation: 0,
            planned_generation: 0,
            updated_ms: now_ms(),
            items: Vec::new(),
        }
    }
}

struct ViewCache {
    key: String,
    checked: Instant,
    items: Vec<Item>,
}

static CACHE: OnceLock<Mutex<Option<ViewCache>>> = OnceLock::new();

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn root() -> PathBuf {
    let home = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(home).join(".jarvis").join("todos")
}

pub fn path(key: &str) -> PathBuf {
    root().join(format!("{key}.json"))
}

fn parse_item(value: &Value) -> Result<Item, String> {
    let content = value["content"]
        .as_str()
        .ok_or("cada tarea necesita content")?
        .trim()
        .to_string();
    if content.is_empty() {
        return Err("una tarea no puede estar vacia".to_string());
    }
    if content.chars().count() > MAX_CONTENT {
        return Err(format!(
            "una tarea no puede pasar de {MAX_CONTENT} caracteres"
        ));
    }
    if content.contains(['\r', '\n', '\t']) {
        return Err("cada tarea debe ocupar una sola linea".to_string());
    }
    let status = value["status"]
        .as_str()
        .ok_or("cada tarea necesita status")?
        .to_string();
    // Estados del tablero de PandaCode: pending -> in_progress -> review -> completed.
    // `review` = terminado pero sin verificar; solo se cierra con evidencia (completed).
    if !matches!(
        status.as_str(),
        "pending" | "in_progress" | "review" | "completed"
    ) {
        return Err(format!(
            "estado invalido para \"{content}\": {status}; usa pending, in_progress, review o completed"
        ));
    }
    Ok(Item { content, status })
}

fn state_from(value: &Value) -> Result<State, String> {
    let generation = value["generation"].as_u64().ok_or("falta generation")?;
    let planned_generation = value["planned_generation"].as_u64().unwrap_or(0);
    let updated_ms = value["updated_ms"].as_u64().unwrap_or(0);
    let values = value["todos"].as_array().ok_or("falta todos")?;
    let mut items = Vec::with_capacity(values.len());
    for value in values {
        items.push(parse_item(value)?);
    }
    Ok(State {
        generation,
        planned_generation,
        updated_ms,
        items,
    })
}

fn state_value(state: &State) -> Value {
    json!({
        "version": 1,
        "generation": state.generation,
        "planned_generation": state.planned_generation,
        "updated_ms": state.updated_ms,
        "todos": state.items.iter().map(|item| json!({
            "content": item.content,
            "status": item.status,
        })).collect::<Vec<Value>>(),
    })
}

fn load(key: &str) -> Result<State, String> {
    let file = path(key);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(error) => return Err(format!("{}: {error}", file.display())),
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("lista de tareas corrupta en {}: {error}", file.display()))?;
    state_from(&value)
        .map_err(|error| format!("lista de tareas invalida en {}: {error}", file.display()))
}

fn save(key: &str, state: &State) -> Result<(), String> {
    let file = path(key);
    let dir = file.parent().ok_or("ruta de tareas invalida")?;
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let tmp = dir.join(format!(".{key}.{}.tmp", std::process::id()));
    let body =
        serde_json::to_string_pretty(&state_value(state)).map_err(|error| error.to_string())?;
    fs::write(&tmp, body).map_err(|error| format!("{}: {error}", tmp.display()))?;
    if file.exists() {
        let backup = file.with_extension("json.bak");
        let _ = fs::copy(&file, &backup);
        fs::remove_file(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    }
    if let Err(error) = fs::rename(&tmp, &file) {
        let backup = file.with_extension("json.bak");
        if !file.exists() && backup.exists() {
            let _ = fs::copy(&backup, &file);
        }
        return Err(format!("{}: {error}", file.display()));
    }
    invalidate();
    Ok(())
}

fn invalidate() {
    if let Some(cache) = CACHE.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
}

fn validate(items: &[Item]) -> Result<(), String> {
    if items.is_empty() {
        return Err("la lista debe contener al menos una tarea".to_string());
    }
    if items.len() > MAX_ITEMS {
        return Err(format!("la lista admite como maximo {MAX_ITEMS} tareas"));
    }
    let mut seen: HashMap<String, ()> = HashMap::new();
    for item in items {
        let key = item.content.to_lowercase();
        if seen.insert(key, ()).is_some() {
            return Err(format!("tarea duplicada: {}", item.content));
        }
    }
    let active = items
        .iter()
        .filter(|item| item.status == "in_progress")
        .count();
    // review no cuenta como trabajo activo: mientras quede algo por hacer debe existir
    // exactamente una tarea in_progress; si solo quedan review, ninguna puede estar activa.
    let por_hacer = items
        .iter()
        .any(|item| matches!(item.status.as_str(), "pending" | "in_progress"));
    if por_hacer && active != 1 {
        return Err(
            "mientras haya trabajo debe existir exactamente una tarea in_progress".to_string(),
        );
    }
    if !por_hacer && active != 0 {
        return Err(
            "una lista sin trabajo pendiente no puede tener tareas in_progress".to_string(),
        );
    }
    Ok(())
}

fn validate_transition(old: &[Item], new: &[Item]) -> Result<(), String> {
    validate(new)?;
    let by_name: HashMap<&str, &Item> = new
        .iter()
        .map(|item| (item.content.as_str(), item))
        .collect();
    for previous in old {
        let current = by_name.get(previous.content.as_str()).ok_or_else(|| {
            format!(
                "no puedes quitar ni renombrar la tarea pendiente: {}",
                previous.content
            )
        })?;
        let valid = match previous.status.as_str() {
            "pending" => matches!(current.status.as_str(), "pending" | "in_progress"),
            "in_progress" => matches!(
                current.status.as_str(),
                "in_progress" | "review" | "completed"
            ),
            "review" => matches!(
                current.status.as_str(),
                "review" | "in_progress" | "completed"
            ),
            "completed" => current.status == "completed",
            _ => false,
        };
        if !valid {
            return Err(format!(
                "transicion invalida para \"{}\": {} -> {}",
                previous.content, previous.status, current.status
            ));
        }
    }
    Ok(())
}

pub fn begin_turn(key: &str) -> Result<(), String> {
    let mut state = match load(key) {
        Ok(state) => state,
        Err(error) => {
            let file = path(key);
            if file.exists() {
                let corrupt = file.with_extension(format!("corrupt-{}.bak", now_ms()));
                let _ = fs::copy(&file, corrupt);
            }
            eprintln!("{error}");
            State::default()
        }
    };
    if state.items.iter().all(|item| item.status == "completed") {
        state.items.clear();
    }
    state.generation = state.generation.saturating_add(1).max(1);
    state.planned_generation = 0;
    state.updated_ms = now_ms();
    save(key, &state)
}

pub fn update(key: &str, values: &[Value]) -> Result<Vec<Item>, String> {
    let mut state = load(key)?;
    let mut items = Vec::with_capacity(values.len());
    for value in values {
        items.push(parse_item(value)?);
    }
    validate_transition(&state.items, &items)?;
    state.items = items;
    state.planned_generation = state.generation;
    state.updated_ms = now_ms();
    save(key, &state)?;
    Ok(state.items)
}

pub fn ensure_planned(key: &str) -> Result<(), String> {
    let state = load(key)?;
    if state.generation == 0
        || state.planned_generation != state.generation
        || state.items.is_empty()
    {
        return Err("primero crea o actualiza la lista con la herramienta todo; Real exige un plan visible antes de modificar nada".to_string());
    }
    Ok(())
}

pub fn unfinished(key: &str) -> Result<Vec<Item>, String> {
    Ok(load(key)?
        .items
        .into_iter()
        .filter(|item| item.status != "completed")
        .collect())
}

pub fn context(key: &str) -> String {
    let state = load(key).unwrap_or_default();
    let mut out = String::from("[Control obligatorio de Real] Antes de implementar, ajustar, ejecutar o cambiar algo, llama a todo con la lista completa y exactamente una tarea in_progress. Usa review para lo terminado pero aun no verificado y completed (cerrado) solo con evidencia observada. Actualiza la lista inmediatamente al terminar cada parte. No quites, renombres ni saltes tareas; no respondas mientras quede alguna pending, in_progress o review.");
    if !state.items.is_empty() {
        out.push_str(" Lista conservada del trabajo anterior:");
        for item in state.items {
            out.push_str(&format!("\n- [{}] {}", item.status, item.content));
        }
    }
    out
}

pub fn view(key: &str) -> Vec<Item> {
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        if let Some(current) = guard.as_ref() {
            if current.key == key && current.checked.elapsed() < Duration::from_millis(180) {
                return current.items.clone();
            }
        }
        let items = load(key).map(|state| state.items).unwrap_or_else(|error| {
            vec![Item {
                content: error,
                status: "error".to_string(),
            }]
        });
        *guard = Some(ViewCache {
            key: key.to_string(),
            checked: Instant::now(),
            items: items.clone(),
        });
        return items;
    }
    Vec::new()
}

pub fn remove(key: &str) {
    let file = path(key);
    let _ = fs::remove_file(&file);
    let _ = fs::remove_file(file.with_extension("json.bak"));
    invalidate();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(content: &str, status: &str) -> Item {
        Item {
            content: content.to_string(),
            status: status.to_string(),
        }
    }

    #[test]
    fn requires_one_active_task() {
        assert!(validate(&[item("leer", "in_progress"), item("editar", "pending")]).is_ok());
        assert!(validate(&[item("leer", "pending")]).is_err());
        assert!(validate(&[item("a", "in_progress"), item("b", "in_progress")]).is_err());
        assert!(validate(&[item("leer", "completed")]).is_ok());
    }

    #[test]
    fn tasks_cannot_disappear_or_skip_states() {
        let old = vec![item("leer", "in_progress"), item("editar", "pending")];
        assert!(validate_transition(
            &old,
            &[item("leer", "completed"), item("editar", "in_progress")]
        )
        .is_ok());
        assert!(validate_transition(&old, &[item("editar", "in_progress")]).is_err());
        assert!(validate_transition(
            &old,
            &[item("leer", "completed"), item("editar", "completed")]
        )
        .is_err());
    }

    #[test]
    fn completed_tasks_stay_completed() {
        let old = vec![item("leer", "completed"), item("editar", "in_progress")];
        assert!(validate_transition(
            &old,
            &[item("leer", "pending"), item("editar", "in_progress")]
        )
        .is_err());
    }

    #[test]
    fn review_es_un_estado_intermedio_antes_de_completed() {
        assert!(parse_item(&json!({"content":"uno", "status":"review"})).is_ok());
        // pending no puede saltarse a review ni a completed
        let old = vec![item("leer", "pending")];
        assert!(validate_transition(&old, &[item("leer", "review")]).is_err());
        assert!(validate_transition(&old, &[item("leer", "completed")]).is_err());
        // in_progress si puede ir a review, y review espera evidencia para cerrarse
        let old = vec![item("leer", "in_progress")];
        assert!(validate_transition(&old, &[item("leer", "review")]).is_ok());
        let old = vec![item("leer", "review")];
        assert!(validate_transition(&old, &[item("leer", "completed")]).is_ok());
        assert!(validate_transition(&old, &[item("leer", "in_progress")]).is_ok());
        assert!(validate_transition(&old, &[item("leer", "pending")]).is_err());
        // review cuenta como sin terminar pero no como trabajo activo
        let solo_review = vec![item("leer", "review")];
        assert!(validate(&solo_review).is_ok());
        assert!(solo_review.iter().any(|i| i.status != "completed"));
    }

    #[test]
    fn validar_falta_una_unica_activa_aunque_haya_review() {
        // solo review: ninguna in_progress y es valido
        assert!(validate(&[item("a", "review"), item("b", "completed")]).is_ok());
        // queda trabajo por hacer: sigue exigiendo una in_progress
        assert!(validate(&[item("a", "review"), item("b", "pending")]).is_err());
        assert!(validate(&[item("a", "review"), item("b", "in_progress")]).is_ok());
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_item(&json!({"content":"", "status":"pending"})).is_err());
        assert!(parse_item(&json!({"content":"uno", "status":"cancelled"})).is_err());
        assert!(validate(&[item("Uno", "in_progress"), item("uno", "pending")]).is_err());
    }
}
