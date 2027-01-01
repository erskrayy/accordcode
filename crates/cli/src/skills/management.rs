//! Standalone removal unlinks only SKILL.md; adjacent resources remain user data.
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

use accordcode_domain::{AccordError, Result};
use nix::{
    fcntl::{Flock, FlockArg, OFlag, openat},
    sys::stat::Mode,
    unistd::{UnlinkatFlags, unlinkat},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{MAX_SKILL_BYTES, Skill};

fn invalid() -> AccordError {
    AccordError::invalid("Skill changed or is not removable. Refresh before confirming deletion.")
}

fn digest(bytes: &[u8]) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn target<'a>(
    project: &'a Path,
    home: &'a Path,
    skill: &'a Skill,
) -> Option<(&'a Path, &'a Path, &'static str)> {
    for (base, scope) in [(project, "workspace"), (home, "user")] {
        let Ok(relative) = skill.path.strip_prefix(base) else {
            continue;
        };
        let parts: Vec<_> = relative.components().collect();
        if let [
            Component::Normal(root),
            Component::Normal(kind),
            Component::Normal(name),
            Component::Normal(file),
        ] = parts.as_slice()
            && (*root == ".accordcode" || *root == ".agents")
            && *kind == "skills"
            && *file == "SKILL.md"
            && name
                .to_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 255 && s != "." && s != "..")
        {
            return Some((base, relative, scope));
        }
    }
    None
}

fn open(dir: &File, name: &std::ffi::OsStr, flags: OFlag) -> Result<File> {
    let file: File = openat(
        dir,
        name,
        flags | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| invalid())?
    .into();
    let meta = file.metadata().map_err(|_| invalid())?;
    if meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    Ok(file)
}

fn directory(base: &Path, relative: &Path) -> Result<File> {
    if !base.is_absolute() {
        return Err(invalid());
    }
    let mut dir = File::open("/").map_err(|_| invalid())?;
    for part in base.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => {
                let file: File = openat(
                    &dir,
                    name,
                    OFlag::O_RDONLY
                        | OFlag::O_DIRECTORY
                        | OFlag::O_NOFOLLOW
                        | OFlag::O_NONBLOCK
                        | OFlag::O_CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|_| invalid())?
                .into();
                dir = file;
            }
            _ => return Err(invalid()),
        }
    }
    let meta = dir.metadata().map_err(|_| invalid())?;
    if meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    for part in relative.parent().ok_or_else(invalid)?.components() {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        dir = open(&dir, name, OFlag::O_RDONLY | OFlag::O_DIRECTORY)?;
    }
    Ok(dir)
}

fn revision(dir: &File) -> Result<String> {
    let file = open(dir, std::ffi::OsStr::new("SKILL.md"), OFlag::O_RDONLY)?;
    let meta = file.metadata().map_err(|_| invalid())?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_SKILL_BYTES {
        return Err(invalid());
    }
    let mut data = Vec::new();
    file.take(MAX_SKILL_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| invalid())?;
    if data.len() as u64 > MAX_SKILL_BYTES {
        return Err(invalid());
    }
    Ok(digest(&data))
}

pub(crate) fn metadata(project: &Path, home: &Path, skill: &Skill) -> Value {
    let Some((base, relative, scope)) = target(project, home, skill) else {
        return json!({"id":null,"revision":null,"removable":false,"scope":"plugin"});
    };
    let id = digest(skill.path.as_os_str().as_encoded_bytes());
    let revision = directory(base, relative)
        .and_then(|dir| revision(&dir))
        .ok();
    json!({"id":id,"revision":revision,"removable":revision.is_some(),"scope":scope,"location":relative})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removal {
    action: String,
    id: String,
    confirm: String,
    revision: String,
}

pub(crate) fn remove(project: &Path, home: &Path, body: Value) -> Result<Value> {
    let request: Removal = serde_json::from_value(body).map_err(|_| invalid())?;
    if request.action != "delete" || request.id.len() != 64 || request.confirm != request.id {
        return Err(invalid());
    }
    let skill = super::discover(project, home)
        .into_iter()
        .find(|skill| digest(skill.path.as_os_str().as_encoded_bytes()) == request.id)
        .ok_or_else(invalid)?;
    let (base, relative, _) = target(project, home, &skill).ok_or_else(invalid)?;
    let dir = directory(base, relative)?;
    let dir = Flock::lock(dir, FlockArg::LockExclusiveNonblock).map_err(|_| invalid())?;
    if revision(&dir)? != request.revision {
        return Err(invalid());
    }
    // A single durable unlink has no partially removed package state to recover.
    unlinkat(&*dir, "SKILL.md", UnlinkatFlags::NoRemoveDir).map_err(|_| invalid())?;
    dir.sync_all().map_err(|_| {
        AccordError::invalid("Skill removed but directory sync failed; refresh before retrying")
    })?;
    Ok(json!({"id":request.id,"deleted":true,"resources_preserved":true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_workspace_root_with_symlink_cannot_redirect_confirmed_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = temp.path().join("workspace");
        let outside = temp.path().join("outside");
        let relative = ".agents/skills/demo/SKILL.md";
        let text = "---\nname: demo\ndescription: fixture\n---\nbody";
        for base in [&project, &outside] {
            std::fs::create_dir_all(base.join(relative).parent().unwrap()).unwrap();
            std::fs::write(base.join(relative), text).unwrap();
        }
        let skill = super::super::discover(&project, home.path()).remove(0);
        let meta = metadata(&project, home.path(), &skill);
        let request = json!({"action":"delete","id":meta["id"],"confirm":meta["id"],"revision":meta["revision"]});
        let moved = temp.path().join("original-workspace");
        std::fs::rename(&project, &moved).unwrap();
        std::os::unix::fs::symlink(&outside, &project).unwrap();
        assert!(remove(&project, home.path(), request).is_err());
        assert_eq!(
            std::fs::read_to_string(outside.join(relative)).unwrap(),
            text
        );
        assert_eq!(std::fs::read_to_string(moved.join(relative)).unwrap(), text);
    }

    #[test]
    fn confirmed_removal_preserves_resources_and_rejects_stale_content() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let dir = home.path().join(".agents/skills/demo");
        std::fs::create_dir_all(&dir).unwrap();
        let text = "---\nname: demo\ndescription: fixture\n---\nbody";
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
        std::fs::write(dir.join("resource.txt"), "keep").unwrap();
        let skill = super::super::discover(project.path(), home.path()).remove(0);
        let meta = metadata(project.path(), home.path(), &skill);
        let request = json!({"action":"delete","id":meta["id"],"confirm":meta["id"],"revision":meta["revision"]});
        std::fs::write(dir.join("SKILL.md"), format!("{text} changed")).unwrap();
        assert!(remove(project.path(), home.path(), request.clone()).is_err());
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
        remove(project.path(), home.path(), request.clone()).unwrap();
        assert!(remove(project.path(), home.path(), request).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join("resource.txt")).unwrap(),
            "keep"
        );
    }
}
