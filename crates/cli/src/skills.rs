//! Discovery of local Agent Skills. Skill files are data, never executed here.
use std::{
    collections::HashSet,
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

const MAX_SKILL_BYTES: u64 = 128 * 1024;
const MAX_SKILLS: usize = 256;

pub(crate) mod management;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub disable_model_invocation: bool,
}

/// Project-specific skills take precedence over user skills; AccordCode-specific
/// directories take precedence over shared .agents directories.
pub fn discover(project: &Path, home: &Path) -> Vec<Skill> {
    scan(project, home, None).0
}

/// The same discovery rules and precedence used in the system prompt. Only an
/// exact, model-invocable manifest may be returned; no inherited directory access.
pub(crate) fn read_discovered_manifest(
    project: &Path,
    home: &Path,
    requested: &Path,
) -> Option<String> {
    if !requested.is_absolute() || requested.file_name()? != "SKILL.md" {
        return None;
    }
    scan(project, home, Some(requested)).1
}

/// Walk each component with no-follow descriptors. This avoids symlink swaps
/// between discovery and the read, hard-link aliases, FIFOs and device files.
fn read_manifest(path: &Path) -> Option<String> {
    use nix::{
        fcntl::{OFlag, openat},
        sys::stat::Mode,
    };
    let mut parts = path.components();
    if parts.next()? != Component::RootDir {
        return None;
    }
    let mut dir = fs::File::open("/").ok()?;
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return None;
        };
        let last = parts.peek().is_none();
        let flags = OFlag::O_RDONLY
            | OFlag::O_NOFOLLOW
            | OFlag::O_NONBLOCK
            | OFlag::O_CLOEXEC
            | if last {
                OFlag::empty()
            } else {
                OFlag::O_DIRECTORY
            };
        let file: fs::File = openat(&dir, name, flags, Mode::empty()).ok()?.into();
        if !last {
            dir = file;
            continue;
        }
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_SKILL_BYTES {
            return None;
        }
        let mut text = String::new();
        (&file)
            .take(MAX_SKILL_BYTES + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX_SKILL_BYTES
            || text.contains('\0')
            || file.metadata().ok()?.nlink() != 1
        {
            return None;
        }
        return Some(text);
    }
    None
}

fn scan(project: &Path, home: &Path, requested: Option<&Path>) -> (Vec<Skill>, Option<String>) {
    let roots = [
        project.join(".accordcode/skills"),
        project.join(".agents/skills"),
        home.join(".accordcode/skills"),
        home.join(".agents/skills"),
    ];
    let mut result = Vec::new();
    let mut names = HashSet::new();
    let mut selected = None;
    for (prefix, root) in roots
        .into_iter()
        .map(|root| (String::new(), root))
        .chain(crate::commands::plugin_dirs(home, "skills"))
    {
        if !root.is_absolute()
            || !fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir())
            || !root
                .parent()
                .is_some_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
        {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if result.len() >= MAX_SKILLS {
                return (result, selected);
            }
            // Do not traverse symlinks: a skill directory is explicitly local data.
            if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let file = path.join("SKILL.md");
            if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= MAX_SKILL_BYTES)
            {
                continue;
            }
            let Some(text) = read_manifest(&file) else {
                continue;
            };
            if let Some((name, description, disable_model_invocation)) = metadata(&text) {
                let name = format!("{prefix}{name}");
                if !names.insert(name.clone()) {
                    continue;
                }
                if requested == Some(file.as_path()) && !disable_model_invocation {
                    selected = Some(text);
                }
                result.push(Skill {
                    name,
                    description,
                    path: file,
                    disable_model_invocation,
                });
            }
        }
    }
    (result, selected)
}

pub(crate) fn metadata(text: &str) -> Option<(String, String, bool)> {
    let mut lines = text.lines().peekable();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let (mut name, mut description, mut closed) = (None, None, false);
    let mut disable_model_invocation = false;
    while let Some(line) = lines.next() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        let raw = raw.trim();
        let value = if key == "description" && (raw.starts_with('>') || raw.starts_with('|')) {
            let mut parts = Vec::new();
            while let Some(next) = lines.peek() {
                if !next.starts_with(char::is_whitespace) {
                    break;
                }
                parts.push(lines.next().unwrap().trim());
            }
            parts.join(if raw.starts_with('|') { "\n" } else { " " })
        } else {
            raw.trim_matches(|c| c == '\u{27}' || c == '"')
                .trim()
                .to_owned()
        };
        if value.is_empty() || value.chars().any(|c| c.is_control() && c != '\n') {
            continue;
        }
        match key {
            "name" => name = Some(value),
            "description" if value.len() > 1024 => {
                let mut end = 1024 - '…'.len_utf8();
                while !value.is_char_boundary(end) {
                    end -= 1;
                }
                description = Some(format!("{}…", &value[..end]));
            }
            "description" => description = Some(value),
            "disable-model-invocation" => {
                disable_model_invocation = value.eq_ignore_ascii_case("true")
            }
            _ => {}
        }
    }
    if !closed {
        return None;
    }
    let name = name?;
    if name.len() > 64
        || !name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return None;
    }
    Some((name, description?, disable_model_invocation))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiline_and_control_characters() {
        assert_eq!(
            metadata("---\nname: test\ndescription: >-\n  first\n  second\n---")
                .unwrap()
                .1,
            "first second"
        );
        assert_eq!(
            metadata("---\nname: test\ndescription: |\n  first\n  second\n---")
                .unwrap()
                .1,
            "first\nsecond"
        );
        assert!(metadata("---\nname: test\ndescription: bad\x1b[31m\n---").is_none());
        let text = format!(
            "---\nname: test\ndescription: |-\n  {}\ndisable-model-invocation: true\n---",
            "я".repeat(600)
        );
        let (_, description, disabled) = metadata(&text).unwrap();
        assert!(description.len() <= 1024 && description.ends_with('…') && disabled);
    }
    #[test]
    fn discovery_precedence_and_symlinks() {
        let base = std::env::temp_dir().join(format!("accord-skills-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let project = base.join("project");
        let home = base.join("home");
        for (root, desc) in [
            (project.join(".agents/skills/one"), "project"),
            (home.join(".agents/skills/one"), "home"),
        ] {
            fs::create_dir_all(&root).unwrap();
            fs::write(
                root.join("SKILL.md"),
                format!("---\nname: one\ndescription: {desc}\n---\n"),
            )
            .unwrap();
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                home.join(".agents/skills/one"),
                project.join(".agents/skills/link"),
            )
            .unwrap();
        }
        let skills = discover(&project, &home);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description, "project");
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn parses_and_rejects_invalid_frontmatter() {
        assert_eq!(
            metadata("---\nname: test-skill\ndescription: 'Helpful'\n---\nbody"),
            Some(("test-skill".into(), "Helpful".into(), false))
        );
        assert!(
            metadata("---\nname: test\ndescription: x\ndisable-model-invocation: true\n---")
                .unwrap()
                .2
        );
        assert!(
            !metadata("---\nname: test\ndescription: x\ndisable-model-invocation: false\n---")
                .unwrap()
                .2
        );
        assert!(metadata("---\nname: Bad\ndescription: x\n---").is_none());
        assert!(metadata("---\nname: test\ndescription: x").is_none());
    }
}
