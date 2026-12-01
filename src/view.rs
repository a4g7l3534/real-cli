// Vista de herramientas en la interfaz: qué hace cada una (comando, archivo, cambio) y su salida debajo.
use serde_json::Value;

const DIM: &str = "\x1b[38;2;156;132;72m";
const RED: &str = "\x1b[38;2;255;102;76m";
const GREEN: &str = "\x1b[38;2;140;214;98m";
const RST: &str = "\x1b[0m";
const MAX_LINES: usize = 16;

fn width() -> usize {
    if crate::hud::on() {
        return crate::hud::width().saturating_sub(8).max(20);
    }
    crossterm::terminal::size()
        .map(|(w, _)| w as usize)
        .unwrap_or(80)
        .max(40)
        .saturating_sub(8)
}

/// Etiqueta de la linea de una herramienta en el registro, como [LECTURA] o [COMANDO].
pub fn kind(title: &str) -> &'static str {
    let n = name(title).to_lowercase();
    match n.as_str() {
        "read" | "list" | "glob" | "grep" => "LECTURA",
        "write" | "edit" => "EDICI\u{d3}N",
        "bash" => "COMANDO",
        "webfetch" => "RED",
        "subagent" => "SUBAGENTE",
        "todo" => "PLAN",
        "job" => "PROCESO",
        "codemode" => "C\u{d3}DIGO",
        _ if ["read", "search", "find", "list"]
            .iter()
            .any(|k| n.contains(k)) =>
        {
            "LECTURA"
        }
        _ if ["write", "edit", "replace"].iter().any(|k| n.contains(k)) => "EDICI\u{d3}N",
        _ if ["shell", "exec", "command", "run"]
            .iter()
            .any(|k| n.contains(k)) =>
        {
            "COMANDO"
        }
        _ if ["fetch", "web", "http"].iter().any(|k| n.contains(k)) => "RED",
        _ if n.contains("agent") => "SUBAGENTE",
        _ => "ACCI\u{d3}N",
    }
}

fn clean(s: &str, n: usize) -> String {
    let t: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let t = t.trim_end();
    if t.chars().count() > n {
        let mut o: String = t.chars().take(n.saturating_sub(1)).collect();
        o.push('\u{2026}');
        o
    } else {
        t.to_string()
    }
}

fn name(title: &str) -> &str {
    title.rsplit('/').next().unwrap_or(title)
}

fn first(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

fn g<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

// ---------- diff de edit y write ----------
//
// Se ve como un diff unificado: numero de linea, '-' en rojo para lo que se quita o cambia, '+' en
// verde para lo nuevo, unas lineas de contexto alrededor y "⋯ N líneas sin cambios ⋯" en los huecos.
// Dentro de una linea cambiada, el trozo que difiere lleva un fondo mas intenso.

const WHITE: &str = "\x1b[38;2;255;240;200m";
const CTX_FG: &str = "\x1b[38;2;200;180;130m";
const DEL_BG: &str = "\x1b[48;2;58;24;28m";
const DEL_HI: &str = "\x1b[48;2;125;36;40m";
const DEL_NO: &str = "\x1b[38;2;200;96;84m";
const INS_BG: &str = "\x1b[48;2;22;50;30m";
const INS_HI: &str = "\x1b[48;2;38;112;56m";
const INS_NO: &str = "\x1b[38;2;118;178;92m";
const CTX: usize = 3;
const MAX_ROWS: usize = 80;
const NEW_FILE_ROWS: usize = 20;
// Por encima de tantas celdas la tabla LCS no compensa y el bloque se muestra como quitar + poner.
const MAX_LCS: usize = 1_000_000;
// Archivos mas grandes no se leen para numerar las lineas.
const MAX_READ: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Eq,
    Del,
    Ins,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Eq(usize, usize),
    Del(usize),
    Ins(usize),
}

struct Row {
    op: Op,
    no: usize,
    text: String,
    hl: Option<(usize, usize)>,
}

/// Un cambio con su sitio en el archivo. first es la linea (desde 1) donde empiezan old y new;
/// 0 si no se pudo ubicar, y entonces no se numeran las lineas.
struct Change {
    old: Vec<String>,
    new: Vec<String>,
    first: usize,
    before: Vec<String>,
    after: Vec<String>,
    skip_before: usize,
    skip_after: usize,
}

impl Change {
    fn loose(old: &str, new: &str) -> Change {
        Change {
            old: old.lines().map(String::from).collect(),
            new: new.lines().map(String::from).collect(),
            first: 0,
            before: Vec::new(),
            after: Vec::new(),
            skip_before: 0,
            skip_after: 0,
        }
    }
}

/// Pasos de un diff por lineas (LCS). Primero se recortan las lineas iguales del principio y del final.
fn steps(a: &[&str], b: &[&str]) -> Vec<Step> {
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf]
    {
        suf += 1;
    }
    let am = &a[pre..a.len() - suf];
    let bm = &b[pre..b.len() - suf];
    let (n, m) = (am.len(), bm.len());
    let mut out: Vec<Step> = (0..pre).map(|i| Step::Eq(i, i)).collect();
    if n > 0 && m > 0 && (n + 1) * (m + 1) <= MAX_LCS {
        let cols = m + 1;
        let mut t = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * cols + j] = if am[i] == bm[j] {
                    t[(i + 1) * cols + j + 1] + 1
                } else {
                    t[(i + 1) * cols + j].max(t[i * cols + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                out.push(Step::Eq(pre + i, pre + j));
                i += 1;
                j += 1;
            } else if i < n && (j == m || t[(i + 1) * cols + j] >= t[i * cols + j + 1]) {
                out.push(Step::Del(pre + i));
                i += 1;
            } else {
                out.push(Step::Ins(pre + j));
                j += 1;
            }
        }
    } else {
        out.extend((0..n).map(|i| Step::Del(pre + i)));
        out.extend((0..m).map(|j| Step::Ins(pre + j)));
    }
    out.extend((0..suf).map(|k| Step::Eq(a.len() - suf + k, b.len() - suf + k)));
    out
}

fn expand(s: &str) -> String {
    let t: String = s
        .replace('\t', "    ")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    t.trim_end().to_string()
}

/// Marca el trozo distinto entre cada linea quitada y la que la reemplaza, si se parecen.
fn pair_highlights(rows: &mut [Row]) {
    let mut i = 0;
    while i < rows.len() {
        if rows[i].op != Op::Del {
            i += 1;
            continue;
        }
        let ds = i;
        while i < rows.len() && rows[i].op == Op::Del {
            i += 1;
        }
        let is = i;
        while i < rows.len() && rows[i].op == Op::Ins {
            i += 1;
        }
        for t in 0..(is - ds).min(i - is) {
            let a: Vec<char> = rows[ds + t].text.chars().collect();
            let b: Vec<char> = rows[is + t].text.chars().collect();
            let mut p = 0;
            while p < a.len() && p < b.len() && a[p] == b[p] {
                p += 1;
            }
            let mut s = 0;
            while s < a.len() - p && s < b.len() - p && a[a.len() - 1 - s] == b[b.len() - 1 - s] {
                s += 1;
            }
            // Si casi nada coincide, toda la linea es distinta y resaltar un trozo no aporta.
            if (p + s) * 2 < a.len().max(b.len()) {
                continue;
            }
            rows[ds + t].hl = Some((p, a.len() - s));
            rows[is + t].hl = Some((p, b.len() - s));
        }
    }
}

fn split_at_char(s: &str, n: usize) -> (&str, &str) {
    let i = s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    s.split_at(i)
}

fn fmt_row(r: &Row, nw: usize, tw: usize) -> String {
    let no = if nw == 0 {
        String::new()
    } else if r.no == 0 {
        " ".repeat(nw)
    } else {
        format!("{:>nw$}", r.no)
    };
    let txt = clean(&r.text, tw);
    if r.op == Op::Eq {
        return format!("    {DIM}{no}{RST}  {CTX_FG}{txt}{RST}");
    }
    let (bg, hi, fg, nc, sign) = if r.op == Op::Del {
        (DEL_BG, DEL_HI, RED, DEL_NO, '-')
    } else {
        (INS_BG, INS_HI, GREEN, INS_NO, '+')
    };
    let n = txt.chars().count();
    let body = match r.hl {
        Some((s, e)) if s < n && e > s => {
            let (a, rest) = split_at_char(&txt, s);
            let (m, z) = split_at_char(rest, e.min(n) - s);
            format!("{a}{hi}{m}{bg}{z}")
        }
        _ => txt.clone(),
    };
    let pad = " ".repeat((tw + 1).saturating_sub(n));
    format!("    {bg}{nc}{no}{fg}{sign} {body}{pad}{RST}")
}

fn skip_line(n: usize, nw: usize) -> String {
    format!(
        "    {DIM}{}  \u{22ef} {n} {} sin cambios \u{22ef}{RST}",
        " ".repeat(nw),
        if n == 1 { "l\u{ed}nea" } else { "l\u{ed}neas" }
    )
}

/// Filas del diff listas para imprimir, con cuantas lineas se añaden y se quitan.
fn render_change(c: &Change, w: usize, max_rows: usize) -> (Vec<String>, usize, usize) {
    let a: Vec<&str> = c.old.iter().map(String::as_str).collect();
    let b: Vec<&str> = c.new.iter().map(String::as_str).collect();
    let st = steps(&a, &b);
    let base = c.first;
    let num = |k: usize| if base == 0 { 0 } else { base + k };
    let mut rows: Vec<Row> = Vec::with_capacity(st.len() + c.before.len() + c.after.len());
    for (k, l) in c.before.iter().enumerate() {
        rows.push(Row {
            op: Op::Eq,
            no: (base + k).saturating_sub(c.before.len()),
            text: expand(l),
            hl: None,
        });
    }
    for s in &st {
        rows.push(match *s {
            Step::Eq(_, j) => Row {
                op: Op::Eq,
                no: num(j),
                text: expand(b[j]),
                hl: None,
            },
            Step::Del(i) => Row {
                op: Op::Del,
                no: num(i),
                text: expand(a[i]),
                hl: None,
            },
            Step::Ins(j) => Row {
                op: Op::Ins,
                no: num(j),
                text: expand(b[j]),
                hl: None,
            },
        });
    }
    for (k, l) in c.after.iter().enumerate() {
        rows.push(Row {
            op: Op::Eq,
            no: num(b.len() + k),
            text: expand(l),
            hl: None,
        });
    }
    let adds = st.iter().filter(|s| matches!(s, Step::Ins(_))).count();
    let dels = st.iter().filter(|s| matches!(s, Step::Del(_))).count();
    pair_highlights(&mut rows);
    // Distancia de cada fila al cambio mas cercano, en dos pasadas: se ve lo que queda a CTX o menos.
    let mut dist = vec![usize::MAX; rows.len()];
    let mut last: Option<usize> = None;
    for i in 0..rows.len() {
        if rows[i].op != Op::Eq {
            last = Some(i);
        }
        if let Some(k) = last {
            dist[i] = i - k;
        }
    }
    last = None;
    for i in (0..rows.len()).rev() {
        if rows[i].op != Op::Eq {
            last = Some(i);
        }
        if let Some(k) = last {
            dist[i] = dist[i].min(k - i);
        }
    }
    let nw = if base == 0 {
        0
    } else {
        rows.iter()
            .map(|r| r.no)
            .max()
            .unwrap_or(0)
            .to_string()
            .len()
    };
    let tw = w.saturating_sub(nw + 2).max(10);
    let mut out = Vec::new();
    let mut hidden = c.skip_before;
    let mut shown = 0;
    for (i, r) in rows.iter().enumerate() {
        if dist[i] > CTX {
            hidden += 1;
            continue;
        }
        if hidden > 0 {
            out.push(skip_line(hidden, nw));
            hidden = 0;
        }
        if shown == max_rows {
            let rest = rows[i..].iter().filter(|r| r.op != Op::Eq).count();
            if rest > 0 {
                out.push(format!(
                    "    {DIM}{}  \u{2026} {rest} l\u{ed}neas cambiadas m\u{e1}s{RST}",
                    " ".repeat(nw)
                ));
            }
            return (out, adds, dels);
        }
        out.push(fmt_row(r, nw, tw));
        shown += 1;
    }
    hidden += c.skip_after;
    if hidden > 0 && base != 0 {
        out.push(skip_line(hidden, nw));
    }
    (out, adds, dels)
}

fn read_small(path: &str) -> Option<String> {
    if path.is_empty() || std::fs::metadata(path).ok()?.len() > MAX_READ {
        return None;
    }
    std::fs::read_to_string(path)
        .ok()
        .map(|t| t.replace("\r\n", "\n"))
}

/// Ubica el edit en el archivo para numerar y dar contexto. Kiro avisa de la herramienta antes de
/// ejecutarla, pero si ya se aplico el archivo tiene new_text en vez de old_text: se prueban los dos.
/// El trozo se amplia a lineas completas, porque old_text puede empezar o acabar a mitad de linea.
fn edit_change(path: &str, old: &str, new: &str) -> (Change, usize) {
    let Some(text) = read_small(path) else {
        return (Change::loose(old, new), 0);
    };
    let found = (!old.is_empty())
        .then(|| text.find(old).map(|i| (i, old.len(), false)))
        .flatten()
        .or_else(|| {
            (!new.is_empty())
                .then(|| text.find(new).map(|i| (i, new.len(), true)))
                .flatten()
        });
    let Some((i, n, applied)) = found else {
        return (Change::loose(old, new), 0);
    };
    let times = if applied {
        1
    } else {
        text.matches(old).count()
    };
    let ls = text[..i].rfind('\n').map_or(0, |k| k + 1);
    let le = if text[..i + n].ends_with('\n') {
        i + n
    } else {
        i + n + text[i + n..].find('\n').unwrap_or(text.len() - i - n)
    };
    let (pre, post) = (&text[ls..i], &text[i + n..le]);
    let (here, other) = if applied { (new, old) } else { (old, new) };
    let here_block = format!("{pre}{here}{post}");
    let other_block = format!("{pre}{other}{post}");
    let (old_block, new_block) = if applied {
        (other_block, here_block)
    } else {
        (here_block, other_block)
    };
    let all: Vec<&str> = text.lines().collect();
    let start = text[..ls].matches('\n').count();
    let span = text[ls..le].lines().count();
    let end = (start + span).min(all.len());
    let b0 = start.saturating_sub(CTX);
    let a1 = (end + CTX).min(all.len());
    let change = Change {
        old: old_block.lines().map(String::from).collect(),
        new: new_block.lines().map(String::from).collect(),
        first: start + 1,
        before: all[b0..start.min(all.len())]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        after: all[end..a1].iter().map(|s| s.to_string()).collect(),
        skip_before: b0,
        skip_after: all.len() - a1,
    };
    (change, times)
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn counts(adds: usize, dels: usize, path: &str) -> String {
    let a = format!(
        "{adds} {} {}",
        if adds == 1 {
            "l\u{ed}nea"
        } else {
            "l\u{ed}neas"
        },
        if adds == 1 {
            "a\u{f1}adida"
        } else {
            "a\u{f1}adidas"
        }
    );
    let d = format!(
        "{dels} {}",
        if dels == 1 { "eliminada" } else { "eliminadas" }
    );
    format!(
        "    {GREEN}{a}{RST}{DIM}, {RST}{RED}{d}{RST}{DIM} en {RST}{WHITE}{}{RST}",
        file_name(path)
    )
}

fn edit_lines(input: &Value, w: usize) -> Vec<String> {
    let path = g(input, "path");
    let old = g(input, "old_text").replace("\r\n", "\n");
    let new = g(input, "new_text").replace("\r\n", "\n");
    let mut o = vec![format!("    {DIM}{}{RST}", clean(path, w))];
    if old == new {
        o.push(format!("    {DIM}(old_text y new_text son iguales){RST}"));
        return o;
    }
    let (change, times) = edit_change(path, &old, &new);
    let (rows, adds, dels) = render_change(&change, w, MAX_ROWS);
    let mut head = counts(adds, dels, path);
    if times > 1 && input["replace_all"].as_bool().unwrap_or(false) {
        head.push_str(&format!(
            "{DIM} \u{b7} {times} sitios, se muestra el primero{RST}"
        ));
    }
    o.push(head);
    if adds == 0 && dels == 0 {
        o.push(format!(
            "    {DIM}(solo cambian saltos de l\u{ed}nea al final){RST}"
        ));
    } else if old.lines().map(str::trim).eq(new.lines().map(str::trim)) {
        o.push(format!(
            "    {DIM}(solo cambian los espacios de sangr\u{ed}a o del final){RST}"
        ));
    }
    o.extend(rows);
    o
}

fn write_lines(input: &Value, w: usize) -> Vec<String> {
    let path = g(input, "path");
    let content = g(input, "content").replace("\r\n", "\n");
    let mut o = vec![format!("    {DIM}{}{RST}", clean(path, w))];
    let old = read_small(path);
    match old {
        Some(old) if old != content => {
            let (rows, adds, dels) = render_change(
                &Change {
                    first: 1,
                    ..Change::loose(&old, &content)
                },
                w,
                MAX_ROWS,
            );
            o.push(counts(adds, dels, path));
            o.extend(rows);
        }
        Some(_) => {
            o.push(format!(
                "    {DIM}{} l\u{ed}neas, {} bytes \u{b7} mismo contenido que el archivo{RST}",
                content.lines().count(),
                content.len()
            ));
        }
        None => {
            let n = content.lines().count();
            o.push(format!("    {GREEN}archivo nuevo{RST}{DIM} \u{b7} {n} {} \u{b7} {} bytes en {RST}{WHITE}{}{RST}", if n == 1 { "l\u{ed}nea" } else { "l\u{ed}neas" }, content.len(), file_name(path)));
            let (rows, _, _) = render_change(
                &Change {
                    first: 1,
                    ..Change::loose("", &content)
                },
                w,
                NEW_FILE_ROWS,
            );
            o.extend(rows);
        }
    }
    o
}
// Lineas que se muestran justo despues del titulo de la herramienta.
pub fn summary(title: &str, input: &Value) -> Vec<String> {
    let w = width();
    let mut o: Vec<String> = Vec::new();
    match name(title) {
        "bash" => {
            let bg = input["background"].as_bool().unwrap_or(false);
            let tag = if bg { "  (segundo plano)" } else { "" };
            o.push(format!(
                "    {DIM}$ {}{}{RST}",
                clean(first(g(input, "command")), w),
                tag
            ));
        }
        "write" => o.extend(write_lines(input, w)),
        "edit" => o.extend(edit_lines(input, w)),
        "read" | "list" => {
            let p = g(input, "path");
            o.push(format!(
                "    {DIM}{}{RST}",
                clean(if p.is_empty() { "." } else { p }, w)
            ));
        }
        "glob" | "grep" => {
            o.push(format!(
                "    {DIM}{} {}{RST}",
                clean(g(input, "pattern"), w),
                clean(g(input, "path"), w)
            ));
        }
        "webfetch" => {
            o.push(format!("    {DIM}{}{RST}", clean(g(input, "url"), w)));
        }
        "job" => {
            o.push(format!(
                "    {DIM}{} {}{RST}",
                g(input, "action"),
                g(input, "id")
            ));
        }
        "subagent" => {
            o.push(format!(
                "    {DIM}{}: {}{RST}",
                g(input, "agent"),
                clean(first(g(input, "prompt")), w)
            ));
        }
        _ => {}
    }
    o
}

// Salida de una herramienta terminada o fallida, recortada, para mostrarla debajo.
pub fn output(u: &Value) -> Vec<String> {
    let title = u["title"].as_str().unwrap_or("");
    if title == "Tool Load" {
        return Vec::new();
    }
    let failed = u["status"].as_str() == Some("failed");
    let mut text = String::new();
    if let Some(arr) = u["content"].as_array() {
        for c in arr {
            if let Some(t) = c["content"]["text"].as_str() {
                text.push_str(t);
                text.push('\n');
            }
        }
    }
    if text.trim().is_empty() {
        text = u["rawOutput"]["message"]
            .as_str()
            .or_else(|| u["rawOutput"]["response"].as_str())
            .unwrap_or("")
            .to_string();
    }
    if text.trim().is_empty() && failed && !u["rawOutput"].is_null() {
        text = u["rawOutput"].to_string();
    }
    let w = width();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut shown: Vec<(String, bool)> = Vec::new();
    let bad = |l: &str| {
        failed
            || (l.starts_with("[exit ") && !l.starts_with("[exit 0]"))
            || (l.starts_with("[check] ") && !l.starts_with("[check] sin problemas"))
    };
    if lines.len() > MAX_LINES {
        for l in &lines[..MAX_LINES - 3] {
            shown.push((clean(l, w), bad(l)));
        }
        shown.push((
            format!("... {} lineas mas", lines.len() - (MAX_LINES - 3) - 2),
            false,
        ));
        for l in &lines[lines.len() - 2..] {
            shown.push((clean(l, w), bad(l)));
        }
    } else {
        for l in &lines {
            shown.push((clean(l, w), bad(l)));
        }
    }
    // esc_result_marker
    shown
        .into_iter()
        .enumerate()
        .map(|(i, (l, b))| {
            let c = if b { RED } else { DIM };
            if i == 0 {
                format!("  {c}\u{2514}{RST} {c}{l}{RST}")
            } else {
                format!("    {c}{l}{RST}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(s: &str) -> String {
        let mut o = String::new();
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\x1b' {
                for d in it.by_ref() {
                    if d == 'm' {
                        break;
                    }
                }
            } else {
                o.push(c);
            }
        }
        o.trim_end().to_string()
    }

    fn tmp(name: &str, body: &str) -> String {
        let p = std::env::temp_dir().join(format!("real_view_{}_{name}", std::process::id()));
        std::fs::write(&p, body).unwrap();
        p.display().to_string()
    }

    #[test]
    fn steps_keep_common_lines_between_changes() {
        let a = ["a", "b", "c", "d"];
        let b = ["a", "B", "c", "d", "e"];
        let s = steps(&a, &b);
        assert_eq!(
            s,
            vec![
                Step::Eq(0, 0),
                Step::Del(1),
                Step::Ins(1),
                Step::Eq(2, 2),
                Step::Eq(3, 3),
                Step::Ins(4)
            ]
        );
    }

    #[test]
    fn edit_is_numbered_from_the_file_before_it_is_applied() {
        let body: String = (1..=20).map(|i| format!("linea {i}\n")).collect();
        let path = tmp("antes.txt", &body.replace('\n', "\r\n"));
        let input = serde_json::json!({ "path": path, "old_text": "linea 10\n", "new_text": "// nueva\nlinea diez\n" });
        let out: Vec<String> = edit_lines(&input, 80).iter().map(|l| strip(l)).collect();
        let _ = std::fs::remove_file(&path);
        assert!(
            out[1].contains("2 l\u{ed}neas a\u{f1}adidas, 1 eliminada en"),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|l| l.contains("\u{22ef} 6 l\u{ed}neas sin cambios \u{22ef}")),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|l| l.trim_start().starts_with("10- linea 10")),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|l| l.trim_start().starts_with("10+ // nueva")),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|l| l.trim_start().starts_with("11+ linea diez")),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|l| l.trim_start().starts_with("12  linea 11")),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|l| l.contains("\u{22ef} 7 l\u{ed}neas sin cambios \u{22ef}")),
            "{out:?}"
        );
    }

    #[test]
    fn edit_already_applied_is_found_by_new_text() {
        let path = tmp("despues.txt", "uno\ndos\nTRES\ncuatro\n");
        let (c, _) = edit_change(&path, "tres", "TRES");
        let _ = std::fs::remove_file(&path);
        assert_eq!(c.first, 3);
        assert_eq!(c.old, vec!["tres"]);
        assert_eq!(c.new, vec!["TRES"]);
        assert_eq!(c.before, vec!["uno", "dos"]);
        assert_eq!(c.after, vec!["cuatro"]);
    }

    #[test]
    fn partial_line_edit_shows_whole_lines_and_marks_the_change() {
        let path = tmp("parcial.rs", "fn a() {\n    let x = 1;\n}\n");
        let (c, _) = edit_change(&path, "x = 1", "x = 2");
        let _ = std::fs::remove_file(&path);
        assert_eq!(c.old, vec!["    let x = 1;"]);
        assert_eq!(c.new, vec!["    let x = 2;"]);
        let (rows, adds, dels) = render_change(&c, 60, MAX_ROWS);
        assert_eq!((adds, dels), (1, 1));
        assert!(
            rows.iter()
                .any(|r| r.contains(DEL_HI) && strip(r).contains("2-     let x = 1;")),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains(INS_HI) && strip(r).contains("2+     let x = 2;")),
            "{rows:?}"
        );
    }

    #[test]
    fn missing_file_still_shows_the_change_without_numbers() {
        let input =
            serde_json::json!({ "path": "no/existe.rs", "old_text": "a\nb", "new_text": "a\nc" });
        let out: Vec<String> = edit_lines(&input, 60).iter().map(|l| strip(l)).collect();
        assert!(out.iter().any(|l| l.trim_start() == "- b"), "{out:?}");
        assert!(out.iter().any(|l| l.trim_start() == "+ c"), "{out:?}");
    }

    #[test]
    fn write_of_new_file_lists_its_first_lines() {
        let input =
            serde_json::json!({ "path": "no/existe/nuevo.txt", "content": "hola\nmundo\n" });
        let out: Vec<String> = write_lines(&input, 60).iter().map(|l| strip(l)).collect();
        assert!(out[1].contains("archivo nuevo"), "{out:?}");
        assert!(out.iter().any(|l| l.trim_start() == "1+ hola"), "{out:?}");
        assert!(out.iter().any(|l| l.trim_start() == "2+ mundo"), "{out:?}");
    }
}
