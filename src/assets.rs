// Recursos que viajan dentro del exe: agentes, skills, chains y los buscadores rg/fd.
// Los archivos de .jarvis siguen pudiendo overridese por nombre, pero si no existen el exe
// funciona igual. Los binarios se extraen a ~/.jarvis/bin la primera vez que se necesitan.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const AGENTS: [&str; 10] = [
    "gentle-explore",
    "gentle-worker",
    "gentle-verify",
    "review-risk",
    "review-resilience",
    "review-readability",
    "review-reliability",
    "jd-judge-a",
    "jd-judge-b",
    "jd-fix-agent",
];

pub const SKILLS: [&str; 4] = [
    "gentle-workflow",
    "scientific-loop",
    "swarm-orchestration",
    "estilo-humano",
];

/// Material de la investigacion de estilo: la sintesis y los diez archivos de 20 extractos.
/// Viaja dentro del exe para que la evidencia exista en cualquier proyecto, no solo en este.
pub const ESTILO: [&str; 11] = [
    "SINTESIS", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10",
];

pub const CHAINS: [&str; 2] = ["4r-review", "hypothesis-loop"];

macro_rules! embedded {
    ($file:expr) => {
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $file))
    };
}

pub fn agent(name: &str) -> Option<&'static str> {
    Some(match name {
        "gentle-explore" => embedded!(".jarvis/agents/gentle-explore.md"),
        "gentle-worker" => embedded!(".jarvis/agents/gentle-worker.md"),
        "gentle-verify" => embedded!(".jarvis/agents/gentle-verify.md"),
        "review-risk" => embedded!(".jarvis/agents/review-risk.md"),
        "review-resilience" => embedded!(".jarvis/agents/review-resilience.md"),
        "review-readability" => embedded!(".jarvis/agents/review-readability.md"),
        "review-reliability" => embedded!(".jarvis/agents/review-reliability.md"),
        "jd-judge-a" => embedded!(".jarvis/agents/jd-judge-a.md"),
        "jd-judge-b" => embedded!(".jarvis/agents/jd-judge-b.md"),
        "jd-fix-agent" => embedded!(".jarvis/agents/jd-fix-agent.md"),
        _ => return None,
    })
}

pub fn skill(name: &str) -> Option<&'static str> {
    // include_str! necesita un literal: la lista cerrada de skills se resuelve aqui.
    Some(match name {
        "gentle-workflow" => embedded!(".jarvis/skills/gentle-workflow/SKILL.md"),
        "scientific-loop" => embedded!(".jarvis/skills/scientific-loop/SKILL.md"),
        "swarm-orchestration" => embedded!(".jarvis/skills/swarm-orchestration/SKILL.md"),
        "estilo-humano" => embedded!(".jarvis/skills/estilo-humano/SKILL.md"),
        _ => return None,
    })
}

/// Un archivo de research-200 por nombre corto (SINTESIS, 01..10).
pub fn estilo(nombre: &str) -> Option<&'static str> {
    Some(match nombre.to_ascii_uppercase().as_str() {
        "SINTESIS" | "RESUMEN" | "" => embedded!("research-200/SINTESIS.md"),
        "01" => embedded!("research-200/01.md"),
        "02" => embedded!("research-200/02.md"),
        "03" => embedded!("research-200/03.md"),
        "04" => embedded!("research-200/04.md"),
        "05" => embedded!("research-200/05.md"),
        "06" => embedded!("research-200/06.md"),
        "07" => embedded!("research-200/07.md"),
        "08" => embedded!("research-200/08.md"),
        "09" => embedded!("research-200/09.md"),
        "10" => embedded!("research-200/10.md"),
        _ => return None,
    })
}

pub fn chain(name: &str) -> Option<&'static str> {
    Some(match name {
        "4r-review" => embedded!(".jarvis/chains/4r-review.chain.md"),
        "hypothesis-loop" => embedded!(".jarvis/chains/hypothesis-loop.chain.md"),
        _ => return None,
    })
}

include!(concat!(env!("OUT_DIR"), "/bins.rs"));

fn install(p: &Path, data: &[u8]) {
    if fs::metadata(p)
        .map(|m| m.len() as usize == data.len())
        .unwrap_or(false)
    {
        return;
    }
    let tmp = p.with_extension("tmp");
    if fs::write(&tmp, data).is_ok() {
        let _ = fs::rename(&tmp, p);
    }
}

/// Extrae rg.exe y fd.exe a ~/.jarvis/bin cuando el exe los lleva dentro (solo en Windows y si
/// estaban en .jarvis/bin al compilar). En el resto de casos se usa el rg/fd del PATH.
pub fn ensure_bins() -> Option<PathBuf> {
    if RG.is_none() && FD.is_none() {
        return None;
    }
    let h = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_default();
    if h.is_empty() {
        return None;
    }
    let d = PathBuf::from(h).join(".jarvis").join("bin");
    if fs::create_dir_all(&d).is_err() {
        return None;
    }
    if let Some(b) = RG {
        install(&d.join("rg.exe"), b);
    }
    if let Some(b) = FD {
        install(&d.join("fd.exe"), b);
    }
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn los_recursos_estan_dentro_del_binario() {
        assert!(agent("gentle-worker")
            .unwrap()
            .contains("Implementation rules"));
        assert!(skill("scientific-loop").unwrap().contains("Hip"));
        assert!(chain("4r-review").unwrap().contains("review-risk"));
        for name in AGENTS {
            assert!(agent(name).is_some(), "{name}");
        }
    }
}
