// Cadenas de agentes importadas de .gentle-shell/agent/chains: pasos secuenciales definidos en
// .jarvis/chains/<nombre>.chain.md. Cada paso delega en un subagente y escribe su informe; el
// controlador (el padre) conserva toda la autoridad sobre hallazgos, correcciones y git.
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Clone)]
struct Step {
    agent: String,
    output: Option<String>,
    progress: bool,
    prompt: String,
}

struct Chain {
    name: String,
    description: String,
    steps: Vec<Step>,
}

fn home() -> PathBuf {
    env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn chain_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        v.push(cwd.join(".jarvis").join("chains"));
    }
    let h = home();
    if !h.as_os_str().is_empty() {
        v.push(h.join(".jarvis").join("chains"));
    }
    v
}

fn plain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn output_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 120
        && s != "."
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn split_fm(t: &str) -> (Vec<(String, String)>, String) {
    let t = t.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut meta = Vec::new();
    if let Some(rest) = t.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for l in rest[..end].lines() {
                if let Some((k, v)) = l.split_once(':') {
                    meta.push((
                        k.trim().to_lowercase(),
                        v.trim().trim_matches('"').to_string(),
                    ));
                }
            }
            return (meta, rest[end + 4..].trim_start_matches('\n').to_string());
        }
    }
    (meta, t)
}

fn field<'a>(meta: &'a [(String, String)], key: &str) -> Option<&'a str> {
    meta.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn parse(name: &str, text: &str) -> Result<Chain, String> {
    if text.len() > 65_536 {
        return Err(format!("la cadena {name} es demasiado grande"));
    }
    let (meta, body) = split_fm(text);
    let mut steps: Vec<Step> = Vec::new();
    let mut cur: Option<Step> = None;
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            if let Some(s) = cur.take() {
                steps.push(s);
            }
            let agent = rest.trim().trim_matches('`').to_string();
            if !plain(&agent) || steps.len() >= 12 {
                return Err(format!("paso de cadena invalido: {agent}"));
            }
            cur = Some(Step {
                agent,
                output: None,
                progress: false,
                prompt: String::new(),
            });
            continue;
        }
        let Some(s) = cur.as_mut() else { continue };
        let low = line.trim().to_lowercase();
        if let Some(v) = low.strip_prefix("output:") {
            s.output = Some(v.trim().trim_matches('`').to_string());
            continue;
        }
        if low.starts_with("outputmode:") {
            continue;
        }
        if let Some(v) = low.strip_prefix("progress:") {
            s.progress = v.trim() == "true";
            continue;
        }
        s.prompt.push_str(line);
        s.prompt.push('\n');
    }
    if let Some(s) = cur.take() {
        steps.push(s);
    }
    if steps.is_empty() {
        return Err(format!(
            "la cadena {name} no tiene pasos (secciones ## <agente>)"
        ));
    }
    for s in &steps {
        if let Some(o) = &s.output {
            if !output_name(o) {
                return Err(format!(
                    "nombre de salida invalido en el paso {}: {o}",
                    s.agent
                ));
            }
        }
        if s.prompt.trim().is_empty() {
            return Err(format!("el paso {} no tiene instrucciones", s.agent));
        }
    }
    Ok(Chain {
        name: name.to_string(),
        description: field(&meta, "description").unwrap_or_default().to_string(),
        steps,
    })
}

/// Carga una cadena por nombre. La del proyecto pisa a la global con el mismo nombre.
fn load(name: &str) -> Result<Chain, String> {
    let name = name.trim();
    if !plain(name) {
        return Err(format!(
            "nombre de cadena invalido: {name} (usa letras, numeros, - y _)"
        ));
    }
    for d in chain_dirs() {
        for f in [format!("{name}.chain.md"), format!("{name}.md")] {
            let p = d.join(f);
            if let Ok(t) = fs::read_to_string(&p) {
                return parse(name, &t);
            }
        }
    }
    if let Some(t) = crate::assets::chain(name) {
        return parse(name, t);
    }
    Err(format!(
        "no existe la cadena {name}. Copia un .chain.md en .jarvis/chains/ o escribe /chain para ver las disponibles"
    ))
}

/// Nombre y descripcion de las cadenas disponibles, para /chain.
pub fn list() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for d in chain_dirs() {
        let Ok(rd) = fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Some(n) = p.file_name().and_then(|x| x.to_str()) else {
                continue;
            };
            let name = n
                .strip_suffix(".chain.md")
                .or_else(|| n.strip_suffix(".md"))
                .unwrap_or("");
            if !plain(name) {
                continue;
            }
            let text = fs::read_to_string(&p).unwrap_or_default();
            let (meta, _) = split_fm(&text);
            let desc = field(&meta, "description").unwrap_or("").to_string();
            out.retain(|(x, _)| x != name);
            out.push((name.to_string(), desc));
        }
    }
    for name in crate::assets::CHAINS {
        if out.iter().any(|(n, _)| n == name) {
            continue;
        }
        if let Some(t) = crate::assets::chain(name) {
            let (meta, _) = split_fm(t);
            out.push((
                name.to_string(),
                field(&meta, "description").unwrap_or("").to_string(),
            ));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn outdir(a: &Value, name: &str) -> Result<PathBuf, String> {
    match a["output_dir"].as_str() {
        Some(d) => {
            let p = Path::new(d);
            if p.is_absolute()
                || p.components()
                    .any(|c| matches!(c, Component::ParentDir | Component::RootDir))
            {
                return Err("output_dir debe ser una ruta relativa dentro del proyecto".to_string());
            }
            Ok(p.to_path_buf())
        }
        None => Ok(crate::limpiar::estado("reports").join(name)),
    }
}

/// Ejecuta todos los pasos en orden. Devuelve un resumen; los informes van a ficheros.
pub fn run(a: &Value) -> Result<String, String> {
    if env::var("JARVIS_SUBAGENT").is_ok() {
        return Err("las cadenas no se pueden anidar dentro de un subagente".to_string());
    }
    let name = a["chain"]
        .as_str()
        .or_else(|| a["name"].as_str())
        .unwrap_or("4r-review");
    let tree = a["tree"]
        .as_str()
        .ok_or("falta 'tree': el arbol de revision que se entrega a cada paso")?;
    if tree.trim().is_empty() || tree.len() > 100_000 {
        return Err("'tree' esta vacio o es demasiado grande".to_string());
    }
    let chain = load(name)?;
    let dir = outdir(a, &chain.name)?;
    fs::create_dir_all(&dir).map_err(|e| format!("no pude crear {}: {e}", dir.display()))?;
    let timeout = a["timeout"].as_u64().unwrap_or(600).clamp(60, 3600);
    let total = chain.steps.len();
    let mut produced: Vec<String> = Vec::new();
    let mut ok = 0usize;
    let mut bad = 0usize;
    let mut summary = format!("cadena {} · {total} pasos\n", chain.name);

    for (i, step) in chain.steps.iter().enumerate() {
        let label = format!("cadena/{}", chain.name);
        if crate::subagent::request_cancelled() {
            summary.push_str(&format!(
                "[{}/{}] {} no se ejecuto: la cadena fue cancelada\n",
                i + 1,
                total,
                step.agent
            ));
            bad += 1;
            continue;
        }
        if step.progress {
            crate::subagent::live(
                &label,
                &format!("[{}/{}] {} en marcha", i + 1, total, step.agent),
            );
        }
        let mut parts = vec![
            format!(
                "You are step {}/{} of the '{}' chain in Real CLI. The controller owns all authority: produce evidence only, never commit, publish or change files outside your role.",
                i + 1,
                total,
                chain.name
            ),
            format!("## Chain step: {}\n{}", step.agent, step.prompt.trim()),
        ];
        if !chain.description.is_empty() {
            parts.push(format!("## Chain purpose\n{}", chain.description));
        }
        parts.push(format!(
            "## Initial review tree (frozen, supplied by the controller)\n{}",
            tree.trim()
        ));
        if !produced.is_empty() {
            parts.push(format!(
                "## Reports already produced by earlier steps (read them if your role needs them)\n{}",
                produced.join("\n")
            ));
        }
        parts.push(
            "Return only what your role contract requires. Exact path:line evidence and exact command output; never invent results."
                .to_string(),
        );
        let prompt = parts.join("\n\n");
        let mut call = json!({
            "agent": step.agent,
            "prompt": prompt,
            "timeout": timeout
        });
        if let Some(m) = a["model"].as_str() {
            call["model"] = json!(m);
        }
        if let Some(e) = a["effort"].as_str() {
            call["effort"] = json!(e);
        }
        match crate::subagent::run(&call) {
            Ok(text) => {
                ok += 1;
                match &step.output {
                    Some(file) => {
                        let p = dir.join(file);
                        fs::write(&p, &text)
                            .map_err(|e| format!("no pude escribir {}: {e}", p.display()))?;
                        summary.push_str(&format!(
                            "[{}/{}] {} -> {} ({} bytes)\n",
                            i + 1,
                            total,
                            step.agent,
                            p.display(),
                            text.len()
                        ));
                        produced.push(p.display().to_string());
                    }
                    None => {
                        summary.push_str(&format!("[{}/{}] {} listo\n", i + 1, total, step.agent))
                    }
                }
                if step.progress {
                    crate::subagent::live(
                        &label,
                        &format!("[{}/{}] {} listo", i + 1, total, step.agent),
                    );
                }
            }
            Err(e) => {
                bad += 1;
                let first = e
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(200)
                    .collect::<String>();
                summary.push_str(&format!(
                    "[{}/{}] {} fallo: {first}\n",
                    i + 1,
                    total,
                    step.agent
                ));
                if step.progress {
                    crate::subagent::live(
                        &label,
                        &format!("[{}/{}] {} fallo", i + 1, total, step.agent),
                    );
                }
            }
        }
    }
    summary.push_str(&format!(
        "{ok} pasos correctos, {bad} fallidos. El controlador decide que hallazgos corregir; ningun paso ha commiteado ni publicado nada.\n"
    ));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsea_pasos_y_opciones() {
        let t = "---\nname: 4r-review\ndescription: Prueba\n---\n\n## review-risk\n\noutput: risk.md\noutputMode: file-only\nprogress: true\n\nRun R1 once.\n\n## review-reliability\n\noutput: reliability.md\n\nRun R3 once.\n";
        let c = parse("4r-review", t).unwrap();
        assert_eq!(c.steps.len(), 2);
        assert_eq!(c.steps[0].agent, "review-risk");
        assert_eq!(c.steps[0].output.as_deref(), Some("risk.md"));
        assert!(c.steps[0].progress);
        assert!(c.steps[0].prompt.contains("Run R1 once."));
        assert!(!c.steps[0].prompt.contains("outputMode"));
        assert!(!c.steps[1].progress);
    }

    #[test]
    fn rechaza_nombres_y_salidas_inseguras() {
        assert!(!plain("../fd"));
        assert!(!plain(""));
        assert!(!output_name("../x.md"));
        assert!(output_name("review-risk-report.md"));
    }
}
