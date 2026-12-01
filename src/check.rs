// Revision automatica de archivos tras write, edit y read: sintaxis, errores del compilador,
// codigo huerfano (sin uso) y archivos huerfanos (que nadie enlaza). El resultado se agrega a la
// salida de la herramienta como lineas "[check] ...". Se apaga con la variable JARVIS_NOCHECK.
use regex::Regex;
use serde_json::Value;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const SKIP: [&str; 6] = [
    ".git",
    "node_modules",
    "target",
    ".venv",
    "__pycache__",
    "dist",
];
const CODE: [&str; 9] = ["rs", "js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "ps1"];
const TEXT: [&str; 17] = [
    "rs", "js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "ps1", "json", "toml", "html", "css", "md",
    "yml", "yaml", "cmd",
];
const PS_PARSE: &str = "$t=$null;$e=$null;[void][System.Management.Automation.Language.Parser]::ParseFile($env:JARVIS_CHK_FILE,[ref]$t,[ref]$e);$e|ForEach-Object{[string]$_.Extent.StartLineNumber+': '+$_.Message}";
const PY_PARSE: &str =
    "import ast,sys;ast.parse(open(sys.argv[1],encoding='utf-8').read(),sys.argv[1])";

// Ejecuta un comando con limite de tiempo. Some((codigo, salida)); codigo -9 si se agoto el tiempo.
pub fn run(mut c: Command, secs: u64) -> Option<(i32, String)> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let mut ch = c.spawn().ok()?;
    let mut so = ch.stdout.take()?;
    let mut se = ch.stderr.take()?;
    let a = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let b = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = se.read_to_end(&mut v);
        v
    });
    let t0 = Instant::now();
    let code = loop {
        match ch.try_wait() {
            Ok(Some(s)) => break s.code().unwrap_or(-1),
            Ok(None) => {
                if t0.elapsed() > Duration::from_secs(secs) {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    return Some((-9, format!("tiempo agotado ({secs} s)")));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(_) => return None,
        }
    };
    let mut s = String::from_utf8_lossy(&a.join().unwrap_or_default()).to_string();
    s.push_str(&String::from_utf8_lossy(&b.join().unwrap_or_default()));
    Some((code, s))
}

fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(r) => PathBuf::from(r),
        None => p.to_path_buf(),
    }
}

fn brief(o: &str, n: usize) -> String {
    let lines: Vec<&str> = o
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let key: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.contains("Error") || l.contains(".js:") || l.starts_with("File "))
        .take(n)
        .collect();
    let pick: Vec<&str> = if key.is_empty() {
        lines[lines.len().saturating_sub(n)..].to_vec()
    } else {
        key
    };
    pick.join(" | ").chars().take(240).collect()
}

// Some(vacio) = revisado y sin errores; Some(errores); None = no se pudo revisar.
fn syntax(p: &Path, ext: &str, text: &str) -> Option<Vec<String>> {
    match ext {
        "json" => Some(match serde_json::from_str::<Value>(text) {
            Ok(_) => vec![],
            Err(e) => vec![format!("error de sintaxis JSON: {e}")],
        }),
        "js" | "mjs" | "cjs" => {
            let mut c = Command::new("node");
            c.arg("--check").arg(p);
            let (code, o) = run(c, 20)?;
            if code == 0 {
                return Some(vec![]);
            }
            let esm = o.contains("Cannot use import statement")
                || o.contains("Unexpected token 'export'");
            if code == -9 || esm || !o.contains("SyntaxError") {
                return None;
            }
            Some(vec![format!("error de sintaxis: {}", brief(&o, 4))])
        }
        "py" => {
            let mut r = None;
            for exe in ["python", "py"] {
                let mut c = Command::new(exe);
                c.args(["-c", PY_PARSE]).arg(p);
                if let Some(x) = run(c, 20) {
                    r = Some(x);
                    break;
                }
            }
            let (code, o) = r?;
            if code == 0 {
                Some(vec![])
            } else if code == -9 || !o.contains("Error") {
                None
            } else {
                Some(vec![format!("error de sintaxis: {}", brief(&o, 3))])
            }
        }
        "luau" => {
            let mut c = Command::new("luau-compile");
            c.arg("--null").arg(p);
            let (code, o) = run(c, 20)?;
            if code == 0 {
                return Some(vec![]);
            }
            if code == -9 || !o.contains("Error") {
                return None;
            }
            Some(vec![format!("error de sintaxis: {}", brief(&o, 4))])
        }
        "ps1" => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", PS_PARSE])
                .env("JARVIS_CHK_FILE", p);
            let (code, o) = run(c, 30)?;
            if code == -9 {
                return None;
            }
            Some(
                o.lines()
                    .filter(|x| !x.trim().is_empty())
                    .take(4)
                    .map(|x| format!("error de sintaxis, linea {}", x.trim()))
                    .collect(),
            )
        }
        _ => None,
    }
}

fn cargo_check(root: &Path, rel: &str) -> Vec<String> {
    let mut c = Command::new("cargo");
    c.args(["check", "--message-format=short", "--color", "never"])
        .current_dir(root);
    let mut paths: Vec<PathBuf> =
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    if let Some(h) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        paths.push(PathBuf::from(h).join(".cargo").join("bin"));
    }
    if let Ok(j) = env::join_paths(paths) {
        c.env("PATH", j);
    }
    let Some((code, o)) = run(c, 90) else {
        return vec!["cargo no esta disponible, no se pudo compilar".to_string()];
    };
    if code == -9 {
        return vec![format!("cargo check no termino ({o})")];
    }
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    let mut errs: Vec<String> = Vec::new();
    let mut orph: Vec<String> = Vec::new();
    let mut warns: Vec<String> = Vec::new();
    let mut others = 0usize;
    for l in o.lines() {
        let n = norm(l);
        let is_err = n.contains(": error");
        let is_warn = n.contains(": warning");
        if !(is_err || is_warn) {
            continue;
        }
        if n.contains(rel) {
            let t = l.trim().to_string();
            if is_err {
                errs.push(t);
            } else if n.contains("never used")
                || n.contains("never read")
                || n.contains("never constructed")
                || n.contains("never called")
                || n.contains("unused")
            {
                orph.push(format!("codigo huerfano: {t}"));
            } else {
                warns.push(format!("aviso: {t}"));
            }
        } else if is_err && n.contains(".rs:") {
            others += 1;
        }
    }
    let mut out: Vec<String> = Vec::new();
    for e in errs.iter().take(6) {
        out.push(format!("error del compilador: {e}"));
    }
    if errs.len() > 6 {
        out.push(format!(
            "... {} errores mas en este archivo",
            errs.len() - 6
        ));
    }
    if others > 0 {
        out.push(format!(
            "{others} error(es) del compilador en otros archivos (revisa con cargo check)"
        ));
    }
    for w in orph.iter().take(4).chain(warns.iter().take(2)) {
        out.push(w.clone());
    }
    if code != 0 && out.is_empty() {
        for l in o
            .lines()
            .filter(|l| l.trim_start().starts_with("error"))
            .take(3)
        {
            out.push(format!("cargo: {}", l.trim()));
        }
    }
    out
}

fn root_of(p: &Path) -> Option<PathBuf> {
    let mut d = p.parent();
    while let Some(x) = d {
        for m in ["Cargo.toml", "package.json", "pyproject.toml", ".git"] {
            if x.join(m).exists() {
                return Some(x.to_path_buf());
            }
        }
        d = x.parent();
    }
    None
}

const MAX_FILES: usize = 4000;

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 8 || out.len() > MAX_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if SKIP.contains(&name.as_str()) {
                continue;
            }
            walk(&p, out, depth + 1);
        } else {
            let x = p
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_lowercase();
            if TEXT.contains(&x.as_str()) {
                out.push(p);
            }
        }
    }
}

fn load(root: &Path) -> Option<Vec<(PathBuf, String)>> {
    let mut files = Vec::new();
    walk(root, &mut files, 0);
    if files.len() > MAX_FILES {
        return None;
    }
    let mut total = 0usize;
    let mut out = Vec::new();
    for f in files {
        let Ok(m) = fs::metadata(&f) else { continue };
        if m.len() > 1_000_000 {
            continue;
        }
        let Ok(t) = fs::read_to_string(&f) else {
            continue;
        };
        total += t.len();
        if total > 40_000_000 {
            return None;
        }
        out.push((f, t));
    }
    Some(out)
}

fn orphan_file(p: &Path, rel: &Path, ext: &str, all: &[(PathBuf, String)]) -> Option<String> {
    let stem = p.file_stem()?.to_str()?.to_string();
    let low = stem.to_lowercase();
    let entry = [
        "main", "index", "lib", "mod", "app", "build", "setup", "conftest", "cli", "server",
        "__init__", "__main__",
    ];
    if entry.contains(&low.as_str()) || low.contains("test") || low.contains("spec") {
        return None;
    }
    let comps: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    let quiet = [
        "test",
        "tests",
        "__tests__",
        "examples",
        "bin",
        "benches",
        "scripts",
        "docs",
        "migrations",
    ];
    if comps.iter().any(|c| quiet.contains(&c.as_str())) {
        return None;
    }
    let rs = ext == "rs";
    if rs && comps.first().map(String::as_str) != Some("src") {
        return None;
    }
    let pat = if rs {
        format!(r"\bmod\s+{}\b", regex::escape(&stem))
    } else {
        format!(r"\b{}\b", regex::escape(&stem))
    };
    let re = Regex::new(&pat).ok()?;
    let used = all.iter().any(|(q, t)| {
        q.as_path() != p && (!rs || q.extension().is_some_and(|x| x == "rs")) && re.is_match(t)
    });
    if used {
        None
    } else if rs {
        Some(format!(
            "archivo huerfano: ningun `mod {stem}` lo declara, asi que no se compila"
        ))
    } else {
        Some(format!("archivo huerfano: ningun otro archivo del proyecto menciona `{stem}` (si es nuevo, conectalo)"))
    }
}

fn orphan_symbols(ext: &str, text: &str, all: &[(PathBuf, String)]) -> Vec<String> {
    let pats: &[&str] = match ext {
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => &[
            r"(?m)^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s*\*?\s*(\w+)",
            r"(?m)^\s*(?:export\s+)?(?:const|let)\s+(\w+)\s*=\s*(?:async\s*)?(?:\(|function|\w+\s*=>)",
        ],
        "py" => &[r"(?m)^\s*def\s+(\w+)", r"(?m)^class\s+(\w+)"],
        "ps1" => &[r"(?mi)^\s*function\s+([\w-]+)"],
        _ => return Vec::new(),
    };
    let mut names: Vec<String> = Vec::new();
    for p in pats {
        if let Ok(re) = Regex::new(p) {
            for c in re.captures_iter(text) {
                let n = c[1].to_string();
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
    }
    let mut out = Vec::new();
    for n in names.into_iter().take(60) {
        if n == "main" || n.starts_with('_') || n.starts_with("test") || n.len() < 2 {
            continue;
        }
        let Ok(re) = Regex::new(&format!(r"\b{}\b", regex::escape(&n))) else {
            continue;
        };
        let c: usize = all.iter().map(|(_, t)| re.find_iter(t).count()).sum();
        if c <= 1 {
            out.push(format!(
                "codigo huerfano: `{n}` no se usa en ningun otro lugar del proyecto"
            ));
        }
    }
    out.truncate(5);
    out
}

fn issues(p: &Path, deep: bool) -> (Vec<&'static str>, Vec<String>) {
    let mut what: Vec<&'static str> = Vec::new();
    let mut found: Vec<String> = Vec::new();
    let ext = p
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_lowercase();
    let Ok(meta) = fs::metadata(p) else {
        return (what, found);
    };
    if !meta.is_file() || meta.len() > 1_000_000 {
        return (what, found);
    }
    let Ok(text) = fs::read_to_string(p) else {
        return (what, found);
    };
    if let Some(v) = syntax(p, &ext, &text) {
        what.push("sintaxis");
        if !v.is_empty() {
            found.extend(v);
            return (what, found);
        }
    }
    let canon = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let Some(root) = root_of(&canon) else {
        return (what, found);
    };
    let rel_p = canon.strip_prefix(&root).unwrap_or(&canon).to_path_buf();
    let skipped = rel_p.components().any(|c| {
        let s = c.as_os_str().to_string_lossy().to_string();
        SKIP.contains(&s.as_str())
    });
    if skipped {
        return (what, found);
    }
    let rel = rel_p.to_string_lossy().replace('\\', "/").to_lowercase();
    if deep && ext == "rs" && root.join("Cargo.toml").exists() {
        what.push("compilador");
        what.push("codigo huerfano");
        found.extend(cargo_check(&plain(&root), &rel));
    }
    if !CODE.contains(&ext.as_str()) {
        return (what, found);
    }
    let scope = if ext == "rs" { root.join("src") } else { root };
    let Some(all) = load(&scope) else {
        return (what, found);
    };
    what.push("archivos huerfanos");
    if let Some(m) = orphan_file(&canon, &rel_p, &ext, &all) {
        found.push(m);
    }
    if ext != "rs" {
        what.push("codigo huerfano");
        found.extend(orphan_symbols(&ext, &text, &all));
    }
    (what, found)
}

// Aviso cuando el archivo escrito deja residuo de sesion o una firma de IA: eso delata el paso de un
// agente por un proyecto que el usuario presenta como propio.
fn residuo(p: &Path) -> String {
    let mut s = String::new();
    if let Some(por) = crate::limpiar::residuo(p) {
        s.push_str(&format!(
            "\n[check] residuo de sesion: {} ({por}). El estado del agente va en ~/.jarvis, no en el proyecto",
            p.display()
        ));
    } else if let Some(por) = crate::limpiar::sospecha(p) {
        s.push_str(&format!(
            "\n[check] rastro de sesion: {} ({por}). Un plan o un registro de build no es parte del proyecto",
            p.display()
        ));
    }
    if let Ok(t) = fs::read_to_string(p) {
        if t.len() < 1_000_000 {
            for m in crate::limpiar::marcas(&t) {
                s.push_str(&format!(
                    "\n[check] firma de IA en el texto (\"{m}\"): el archivo no debe decir quien lo escribio"
                ));
            }
        }
    }
    s
}

// Texto para agregar a la salida de la herramienta. deep = true tras write y edit (compila Rust);
// con read solo se avisa si hay problemas.
pub fn note(p: &Path, deep: bool) -> String {
    if env::var_os("JARVIS_NOCHECK").is_some() {
        return String::new();
    }
    let aviso = residuo(p);
    let (what, found) = issues(p, deep);
    if what.is_empty() {
        return aviso;
    }
    if found.is_empty() {
        return if deep {
            format!("\n[check] sin problemas ({})", what.join(", ")) + &aviso
        } else {
            aviso
        };
    }
    let mut s = String::new();
    for f in found.iter().take(10) {
        s.push_str("\n[check] ");
        s.push_str(&f.replace('\n', " "));
    }
    if found.len() > 10 {
        s.push_str(&format!("\n[check] ... {} mas", found.len() - 10));
    }
    s.push_str(&aviso);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let root = env::temp_dir().join(format!("real_check_{name}_{}", std::process::id()));
        let refs = root.join("referencias");
        fs::create_dir_all(&refs).unwrap();
        for i in 0..4100 {
            fs::write(refs.join(format!("{i}.md")), "x").unwrap();
        }
        root
    }

    #[test]
    fn avisa_cuando_lo_escrito_deja_rastro_de_la_sesion() {
        let dir = env::temp_dir().join(format!("real_check_res_{}", std::process::id()));
        fs::create_dir_all(dir.join(".jarvis")).unwrap();
        let estado = dir.join(".jarvis").join("codemode-store.json");
        fs::write(&estado, "{}").unwrap();
        let plan = dir.join("tasks-mod.md");
        fs::write(&plan, "# t\n").unwrap();
        let texto = note(&estado, true);
        let otro = note(&plan, true);
        fs::remove_dir_all(&dir).unwrap();
        assert!(texto.contains("residuo de sesion"), "{texto:?}");
        assert!(otro.contains("rastro de sesion"), "{otro:?}");
    }

    #[test]
    fn rust_modules_are_judged_by_src_even_behind_a_big_folder() {
        let root = sandbox("rs");
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::write(src.join("main.rs"), "mod mcp;\nfn main() {}\n").unwrap();
        fs::write(src.join("mcp.rs"), "pub fn f() {}\n").unwrap();
        fs::write(src.join("lost.rs"), "pub fn g() {}\n").unwrap();
        let (what, declared) = issues(&src.join("mcp.rs"), false);
        let (_, lost) = issues(&src.join("lost.rs"), false);
        fs::remove_dir_all(&root).unwrap();
        assert!(what.contains(&"archivos huerfanos"), "{what:?}");
        assert!(declared.is_empty(), "{declared:?}");
        assert!(lost.iter().any(|f| f.contains("mod lost")), "{lost:?}");
    }

    #[test]
    fn luau_syntax_errors_name_the_line() {
        if run(Command::new("luau-compile"), 10).is_none() {
            return;
        }
        let dir = env::temp_dir().join(format!("real_check_luau_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let roto = dir.join("roto.luau");
        let bien = dir.join("bien.luau");
        fs::write(&roto, "local x =\nif then end\n").unwrap();
        fs::write(
            &bien,
            "local t = {}\nfor _, v in t do\n\tprint(if v then v else 0)\nend\n",
        )
        .unwrap();
        let bad = syntax(&roto, "luau", "");
        let good = syntax(&bien, "luau", "");
        fs::remove_dir_all(&dir).unwrap();
        let bad = bad.expect("luau revisado");
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].contains("(2,4): SyntaxError"), "{bad:?}");
        assert_eq!(good, Some(vec![]));
    }

    #[test]
    fn incomplete_scan_does_not_claim_orphans() {
        let root = sandbox("ts");
        fs::create_dir_all(root.join("zz")).unwrap();
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::write(root.join("widget.ts"), "export function paint() {}\n").unwrap();
        fs::write(
            root.join("zz").join("main.ts"),
            "import { paint } from '../widget';\npaint();\n",
        )
        .unwrap();
        let (what, found) = issues(&root.join("widget.ts"), false);
        fs::remove_dir_all(&root).unwrap();
        assert!(!what.contains(&"archivos huerfanos"), "{what:?}");
        assert!(found.is_empty(), "{found:?}");
    }
}
