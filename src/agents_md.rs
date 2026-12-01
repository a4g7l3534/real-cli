use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_DEPTH: usize = 24;
const MAX_FILES: usize = 128;
const MAX_FILE_BYTES: usize = 16_000;
const MAX_CONTEXT_BYTES: usize = 64_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Document {
    path: PathBuf,
    relative: PathBuf,
    scope: PathBuf,
    depth: usize,
}

fn cwd() -> PathBuf {
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn workspace_root_from(start: &Path) -> PathBuf {
    let start = fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    for directory in start.ancestors() {
        if directory.join(".git").exists() {
            return directory.to_path_buf();
        }
    }
    start
}

fn workspace_root() -> PathBuf {
    workspace_root_from(&cwd())
}

fn ignored_directory(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".jarvis"
            | ".gradle"
            | ".next"
            | "node_modules"
            | "target"
            | "build"
            | "dist"
            | "out"
    )
}

fn agents_file(directory: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(directory).ok()?;
    let mut candidates = entries
        .flatten()
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_file()
                || !entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("AGENTS.md")
            {
                return None;
            }
            Some(entry.path())
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|path| {
        let canonical = path.file_name().and_then(|name| name.to_str()) == Some("AGENTS.md");
        (!canonical, path.to_string_lossy().to_lowercase())
    });
    candidates.into_iter().next()
}

fn discover_from(root: &Path) -> Vec<Document> {
    let mut documents = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((directory, depth)) = stack.pop() {
        if documents.len() >= MAX_FILES || depth > MAX_DEPTH {
            continue;
        }
        if let Some(path) = agents_file(&directory) {
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            let scope = relative
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .to_path_buf();
            documents.push(Document {
                path,
                relative,
                scope,
                depth,
            });
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut children = entries
            .flatten()
            .filter_map(|entry| {
                let file_type = entry.file_type().ok()?;
                if !file_type.is_dir() || file_type.is_symlink() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if ignored_directory(&name) {
                    return None;
                }
                Some(entry.path())
            })
            .collect::<Vec<_>>();
        children.sort_by_key(|path| path.to_string_lossy().to_lowercase());
        for child in children.into_iter().rev() {
            stack.push((child, depth + 1));
        }
    }
    documents.sort_by_key(|document| {
        (
            document.depth,
            document.relative.to_string_lossy().to_lowercase(),
        )
    });
    documents
}

fn slash(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    if value.is_empty() {
        ".".to_string()
    } else {
        value
    }
}

fn clip(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.to_string();
    }
    let mut end = limit;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n...[contenido recortado; usa read antes de trabajar en este subarbol]",
        &value[..end]
    )
}

fn context_from(root: &Path) -> String {
    let documents = discover_from(root);
    if documents.is_empty() {
        return String::new();
    }
    let mut output = String::from(
        "\n\n# Project AGENTS.md instructions (mandatory)\nEach AGENTS.md applies to every file below its directory. When instructions conflict, the AGENTS.md closest to the file being changed wins. The user's explicit request has higher priority. Before changing a file whose applicable document was clipped, read that AGENTS.md first.\n",
    );
    output.push_str(&format!("Workspace root: {}\n", root.display()));
    output.push_str("Discovered files:\n");
    for document in &documents {
        output.push_str(&format!(
            "- {} (scope: {})\n",
            slash(&document.relative),
            slash(&document.scope)
        ));
    }
    for document in documents {
        let body = fs::read_to_string(&document.path).unwrap_or_default();
        if body.trim().is_empty() {
            continue;
        }
        let section = format!(
            "\n## {} (scope: {})\n{}\n",
            slash(&document.relative),
            slash(&document.scope),
            clip(body.trim(), MAX_FILE_BYTES)
        );
        if output.len() + section.len() > MAX_CONTEXT_BYTES {
            output.push_str(&format!(
                "\n## {} (scope: {})\n[contenido no insertado por limite de contexto; usa read antes de trabajar en este subarbol]\n",
                slash(&document.relative),
                slash(&document.scope)
            ));
            continue;
        }
        output.push_str(&section);
    }
    output
}

pub fn context() -> String {
    context_from(&workspace_root())
}

pub fn snapshot() -> HashMap<PathBuf, (SystemTime, u64)> {
    let root = workspace_root();
    discover_from(&root)
        .into_iter()
        .filter_map(|document| {
            let metadata = fs::metadata(&document.path).ok()?;
            Some((
                document.path,
                (metadata.modified().unwrap_or(UNIX_EPOCH), metadata.len()),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = env::temp_dir().join(format!(
            "real_agents_md_{}_{}_{}",
            name,
            std::process::id(),
            stamp
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn git_directory_defines_workspace_root() {
        let root = sandbox("root");
        let nested = root.join("packages").join("client");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            workspace_root_from(&nested),
            fs::canonicalize(&root).unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn discovers_root_and_nested_documents_in_precedence_order() {
        let root = sandbox("discover");
        fs::write(root.join("AGENTS.md"), "root rules").unwrap();
        fs::create_dir_all(root.join("packages").join("client")).unwrap();
        fs::write(root.join("packages").join("AGENTS.md"), "package rules").unwrap();
        fs::write(
            root.join("packages").join("client").join("agents.md"),
            "client rules",
        )
        .unwrap();
        let documents = discover_from(&root);
        let paths = documents
            .iter()
            .map(|document| slash(&document.relative))
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            vec![
                "AGENTS.md",
                "packages/AGENTS.md",
                "packages/client/agents.md"
            ]
        );
        assert_eq!(slash(&documents[2].scope), "packages/client");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn context_includes_contents_scopes_and_precedence_rule() {
        let root = sandbox("context");
        fs::write(root.join("AGENTS.md"), "root instruction").unwrap();
        fs::create_dir_all(root.join("client")).unwrap();
        fs::write(root.join("client").join("AGENTS.md"), "client instruction").unwrap();
        let output = context_from(&root);
        assert!(output.contains("closest to the file being changed wins"));
        assert!(output.contains("## AGENTS.md (scope: .)\nroot instruction"));
        assert!(output.contains("## client/AGENTS.md (scope: client)\nclient instruction"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skips_generated_and_configuration_directories() {
        let root = sandbox("ignored");
        for directory in ["target", "node_modules", ".jarvis", ".git"] {
            fs::create_dir_all(root.join(directory)).unwrap();
            fs::write(root.join(directory).join("AGENTS.md"), directory).unwrap();
        }
        assert!(discover_from(&root).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn canonical_name_wins_when_both_casings_exist() {
        let root = sandbox("case");
        fs::write(root.join("agents.md"), "lower").unwrap();
        fs::write(root.join("AGENTS.md"), "canonical").unwrap();
        let documents = discover_from(&root);
        assert_eq!(documents.len(), 1);
        assert!(documents[0]
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("AGENTS.md")));
        fs::remove_dir_all(root).unwrap();
    }
}
