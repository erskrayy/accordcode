//! Discovery of instruction memory files.
//!
//! AccordCode reads its own `AGENTS.md` and imports `CLAUDE.md` and the
//! legacy `.agent.md` from the same directories. Global instructions live in
//! `~/.accordcode/AGENTS.md` (and `~/.accordcode/CLAUDE.md`). Files are
//! loaded from the outermost ancestor down to the working directory so that
//! more specific instructions come later.
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

pub const MAX_FILE_BYTES: usize = 16 * 1024;
pub const MAX_TOTAL_BYTES: usize = 32 * 1024;

const LOCAL_NAMES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", ".agent.md"];
const GLOBAL_NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFile {
    pub path: PathBuf,
    pub content: String,
    pub truncated: bool,
}

/// Collect non-empty memory files in prompt order. `home` is optional so
/// tests and unusual environments can disable global instructions.
pub fn discover(cwd: &Path, home: Option<&Path>) -> Vec<MemoryFile> {
    let mut candidates = Vec::new();
    if let Some(home) = home {
        for name in GLOBAL_NAMES {
            candidates.push(home.join(".accordcode").join(name));
        }
    }
    let mut ancestors: Vec<&Path> = cwd.ancestors().collect();
    ancestors.reverse();
    for directory in ancestors {
        for name in LOCAL_NAMES {
            candidates.push(directory.join(name));
        }
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let mut total = 0usize;
    for path in candidates {
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(key) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let remaining = MAX_TOTAL_BYTES.saturating_sub(total);
        if remaining == 0 {
            break;
        }
        let limit = MAX_FILE_BYTES.min(remaining);
        let truncated = bytes.len() > limit;
        let slice = &bytes[..bytes.len().min(limit)];
        let text = String::from_utf8_lossy(slice);
        if text.trim().is_empty() {
            continue;
        }
        total += slice.len();
        files.push(MemoryFile {
            path,
            content: text.into_owned(),
            truncated,
        });
    }
    files
}

/// Format discovered memory for the system prompt.
pub fn render(files: &[MemoryFile]) -> String {
    let mut out = String::new();
    for file in files {
        out.push_str(&format!("\n--- {} ---\n", file.path.display()));
        out.push_str(&file.content);
        if file.truncated {
            out.push_str("\n… [memory truncated]\n");
        } else if !file.content.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    fn temp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "accordcode-memory-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .unwrap();
        path
    }

    #[test]
    fn loads_global_parent_and_current_files_in_order() {
        let home = temp("home");
        let project = temp("project");
        let nested = project.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(home.join(".accordcode")).unwrap();
        fs::write(home.join(".accordcode/AGENTS.md"), "global rule\n").unwrap();
        fs::write(project.join("AGENTS.md"), "parent agents\n").unwrap();
        fs::write(project.join("CLAUDE.md"), "parent claude\n").unwrap();
        fs::write(nested.join("AGENTS.md"), "local agents\n").unwrap();
        fs::write(nested.join(".agent.md"), "local legacy\n").unwrap();

        let files = discover(&nested, Some(&home));
        let names: Vec<String> = files
            .iter()
            .map(|file| {
                file.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "AGENTS.md",
                "AGENTS.md",
                "CLAUDE.md",
                "AGENTS.md",
                ".agent.md"
            ]
        );
        assert_eq!(files[0].content, "global rule\n");
        assert_eq!(files[1].content, "parent agents\n");
        assert_eq!(files[2].content, "parent claude\n");
        assert_eq!(files[3].content, "local agents\n");
        assert_eq!(files[4].content, "local legacy\n");
        let prompt = render(&files);
        assert!(prompt.find("global rule").unwrap() < prompt.find("parent agents").unwrap());
        assert!(prompt.find("parent claude").unwrap() < prompt.find("local agents").unwrap());
        assert!(prompt.find("local agents").unwrap() < prompt.find("local legacy").unwrap());
        fs::remove_dir_all(&home).unwrap();
        fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn truncates_oversized_files_and_stops_at_total_cap() {
        let home = temp("cap-home");
        let project = temp("cap-project");
        fs::write(project.join("AGENTS.md"), "a".repeat(MAX_FILE_BYTES + 100)).unwrap();
        fs::write(project.join("CLAUDE.md"), "b".repeat(MAX_FILE_BYTES + 100)).unwrap();
        fs::write(project.join(".agent.md"), "c".repeat(MAX_FILE_BYTES + 100)).unwrap();

        let files = discover(&project, Some(&home));
        assert_eq!(files.len(), 2);
        assert!(files[0].truncated);
        assert!(files[1].truncated);
        assert_eq!(files[0].content.len(), MAX_FILE_BYTES);
        assert_eq!(files[1].content.len(), MAX_FILE_BYTES);
        assert!(render(&files).contains("[memory truncated]"));
        fs::remove_dir_all(&home).unwrap();
        fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn skips_directories_and_empty_files() {
        let home = temp("skip-home");
        let project = temp("skip-project");
        fs::write(project.join("AGENTS.md"), "  \n").unwrap();
        fs::create_dir(project.join("CLAUDE.md")).unwrap();
        let files = discover(&project, Some(&home));
        assert!(files.is_empty());
        fs::remove_dir_all(&home).unwrap();
        fs::remove_dir_all(&project).unwrap();
    }
}
