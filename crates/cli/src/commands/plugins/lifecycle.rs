use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{File, Metadata},
    io::{self, Error, Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

use nix::{
    dir::Dir,
    fcntl::{Flock, FlockArg, OFlag, openat, renameat},
    sys::stat::{Mode, mkdirat},
    unistd::{UnlinkatFlags, unlinkat},
};

use super::{DISABLED, valid_component};

const STAGE: &str = ".accordcode-stage-";
const REMOVED: &str = ".accordcode-removed-";

fn invalid() -> io::Error {
    Error::other("Unsafe or changed plugin storage")
}

fn owned(meta: &Metadata) -> bool {
    meta.uid() == nix::unistd::geteuid().as_raw()
        && meta.mode() & 0o022 == 0
        && (!meta.is_dir() || meta.mode() & 0o700 == 0o700)
}

fn open(dir: &File, name: &Path, flags: OFlag) -> io::Result<File> {
    Ok(openat(
        dir,
        name,
        flags | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK,
        Mode::from_bits_truncate(0o600),
    )?
    .into())
}

fn directory(parent: &File, name: &str, create: bool) -> io::Result<File> {
    if create {
        match mkdirat(parent, name, Mode::from_bits_truncate(0o700)) {
            Ok(()) => parent.sync_all()?,
            Err(nix::errno::Errno::EEXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let dir = open(
        parent,
        Path::new(name),
        OFlag::O_DIRECTORY | OFlag::O_RDONLY,
    )?;
    if !owned(&dir.metadata()?) {
        return Err(invalid());
    }
    Ok(dir)
}

// Pin every ancestor: replacing a directory with a symlink cannot redirect I/O.
fn absolute_dir(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    let mut dir = File::open("/")?;
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                dir = open(&dir, Path::new(name), OFlag::O_DIRECTORY | OFlag::O_RDONLY)?;
            }
            _ => return Err(invalid()),
        }
    }
    Ok(dir)
}

pub(super) fn read_file(path: &Path, max: u64) -> io::Result<Option<String>> {
    let Some(parent) = path.parent() else {
        return Err(invalid());
    };
    let dir = absolute_dir(parent)?;
    let Some(name) = path.file_name() else {
        return Err(invalid());
    };
    let file = match open(&dir, Path::new(name), OFlag::O_RDONLY) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) if matches!(error.raw_os_error(), Some(nix::libc::ELOOP)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > max {
        return Ok(None);
    }
    let mut text = String::new();
    file.take(max + 1).read_to_string(&mut text)?;
    Ok((text.len() as u64 <= max).then_some(text))
}

fn entries(dir: &File) -> io::Result<Vec<OsString>> {
    let mut scan = Dir::openat(
        dir,
        ".",
        OFlag::O_DIRECTORY | OFlag::O_RDONLY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let mut names = Vec::new();
    for entry in scan.iter() {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        names.push(std::ffi::OsStr::from_bytes(name).to_owned());
        if names.len() > 1024 {
            return Err(invalid());
        }
    }
    names.sort();
    Ok(names)
}

fn tree(
    dir: &File,
    path: &Path,
    files: &mut BTreeMap<PathBuf, Option<Vec<u8>>>,
    bytes: &mut usize,
) -> io::Result<()> {
    if path.components().count() > 8 || !owned(&dir.metadata()?) {
        return Err(invalid());
    }
    for name in entries(dir)? {
        let child = open(dir, Path::new(&name), OFlag::O_RDONLY)?;
        let meta = child.metadata()?;
        if !owned(&meta) {
            return Err(invalid());
        }
        let relative = path.join(&name);
        if meta.is_dir() {
            files.insert(relative.clone(), None);
            tree(&child, &relative, files, bytes)?;
        } else if meta.is_file() && meta.nlink() == 1 && meta.len() <= 2 * 1024 * 1024 {
            let mut data = Vec::new();
            child.take(2 * 1024 * 1024 + 1).read_to_end(&mut data)?;
            *bytes += data.len();
            if data.len() > 2 * 1024 * 1024 || *bytes > 4 * 1024 * 1024 {
                return Err(invalid());
            }
            files.insert(relative, Some(data));
        } else {
            return Err(invalid());
        }
        if files.len() > 1024 {
            return Err(invalid());
        }
    }
    Ok(())
}

fn revision_dir(dir: &File) -> io::Result<String> {
    let mut files = BTreeMap::new();
    tree(dir, Path::new(""), &mut files, &mut 0)?;
    let mut hash = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    for (path, data) in files {
        let path = path.as_os_str().as_bytes();
        hash.update(&(path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update(&[u8::from(data.is_some())]);
        if let Some(data) = data {
            hash.update(&(data.len() as u64).to_le_bytes());
            hash.update(&data);
        }
    }
    Ok(hash
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub(super) fn revision(path: &Path) -> io::Result<String> {
    revision_dir(&absolute_dir(path)?)
}

pub(crate) fn lock(home: &Path) -> io::Result<Flock<File>> {
    let home = absolute_dir(home)?;
    if !owned(&home.metadata()?) {
        return Err(invalid());
    }
    let config = directory(&home, ".accordcode", true)?;
    let file = open(
        &config,
        Path::new("plugins.lock"),
        OFlag::O_CREAT | OFlag::O_WRONLY,
    )?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || !owned(&meta) {
        return Err(invalid());
    }
    Flock::lock(file, FlockArg::LockExclusiveNonblock)
        .map_err(|_| Error::other("Plugins are busy. Refresh and retry."))
}

fn root(home: &Path) -> io::Result<File> {
    let home = absolute_dir(home)?;
    let config = directory(&home, ".accordcode", false)?;
    directory(&config, "plugins", true)
}

fn transaction_name(prefix: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "{prefix}{:x}-{:x}-{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

fn transaction(name: &str) -> bool {
    [STAGE, REMOVED].iter().any(|prefix| {
        name.strip_prefix(prefix).is_some_and(|suffix| {
            let parts: Vec<_> = suffix.split('-').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_hexdigit()))
        })
    })
}

fn clear(dir: &File, depth: usize) -> io::Result<()> {
    if depth > 8 {
        return Err(invalid());
    }
    for name in entries(dir)? {
        let child = open(dir, Path::new(&name), OFlag::O_RDONLY)?;
        let meta = child.metadata()?;
        if !owned(&meta) {
            return Err(invalid());
        }
        let flags = if meta.is_dir() {
            clear(&child, depth + 1)?;
            UnlinkatFlags::RemoveDir
        } else if meta.is_file() && meta.nlink() == 1 {
            UnlinkatFlags::NoRemoveDir
        } else {
            return Err(invalid());
        };
        unlinkat(dir, Path::new(&name), flags)?;
    }
    dir.sync_all()?;
    Ok(())
}

fn recover(root: &File) -> io::Result<()> {
    for name in entries(root)? {
        if !name.to_str().is_some_and(transaction) {
            continue;
        }
        let dir = open(root, Path::new(&name), OFlag::O_DIRECTORY | OFlag::O_RDONLY)?;
        revision_dir(&dir)?;
        clear(&dir, 0)?;
        unlinkat(root, Path::new(&name), UnlinkatFlags::RemoveDir)?;
        root.sync_all()?;
    }
    Ok(())
}

pub(super) fn install(
    home: &Path,
    name: &str,
    files: &BTreeMap<PathBuf, String>,
    activate: bool,
) -> io::Result<()> {
    if !valid_component(name)
        || name.len() > 128
        || files.is_empty()
        || files.len() > 256
        || files.values().map(String::len).sum::<usize>() > 2 * 1024 * 1024
    {
        return Err(invalid());
    }
    for path in files.keys() {
        let parts: Vec<_> = path.components().collect();
        let valid = match parts.as_slice() {
            [Component::Normal(kind), Component::Normal(file)]
                if *kind == "commands" || *kind == "agents" =>
            {
                file.to_str()
                    .and_then(|name| name.strip_suffix(".md"))
                    .is_some_and(valid_component)
            }
            [
                Component::Normal(kind),
                Component::Normal(name),
                Component::Normal(file),
            ] if *kind == "skills" && *file == "SKILL.md" => {
                name.to_str().is_some_and(valid_component)
            }
            _ => false,
        };
        if !valid {
            return Err(invalid());
        }
    }
    let _lock = lock(home)?;
    let root = root(home)?;
    recover(&root)?;
    let names = entries(&root)?;
    if names.iter().any(|entry| entry == name) {
        return Err(Error::other("Plugin already exists"));
    }
    if names.len() >= 128 {
        return Err(Error::other("Plugin directory limit reached (128 entries)"));
    }
    let stage_name = transaction_name(STAGE);
    let stage = directory(&root, &stage_name, true)?;
    let result = (|| {
        directory(&stage, DISABLED, true)?;
        for (relative, text) in files {
            let mut dir = stage.try_clone()?;
            let mut parts = relative.components().peekable();
            while let Some(Component::Normal(part)) = parts.next() {
                if parts.peek().is_some() {
                    dir = directory(&dir, part.to_str().ok_or_else(invalid)?, true)?;
                } else {
                    let mut file = open(
                        &dir,
                        Path::new(part),
                        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL,
                    )?;
                    file.write_all(text.as_bytes())?;
                    file.sync_all()?;
                    dir.sync_all()?;
                }
            }
        }
        if activate {
            unlinkat(&stage, DISABLED, UnlinkatFlags::RemoveDir)?;
        }
        stage.sync_all()?;
        renameat(&root, stage_name.as_str(), &root, name)?;
        root.sync_all()
    })();
    if result.is_err() {
        let _ = recover(&root);
    }
    result
}

pub(super) fn toggle(home: &Path, name: &str, enable: bool) -> io::Result<()> {
    if !valid_component(name) || name.len() > 128 {
        return Err(invalid());
    }
    let _lock = lock(home)?;
    let root = root(home)?;
    recover(&root)?;
    let package = directory(&root, name, false)?;
    revision_dir(&package)?;
    match open(&package, Path::new(DISABLED), OFlag::O_RDONLY) {
        Ok(marker) if enable => {
            let flags = if marker.metadata()?.is_dir() {
                UnlinkatFlags::RemoveDir
            } else {
                UnlinkatFlags::NoRemoveDir
            };
            unlinkat(&package, DISABLED, flags)?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !enable {
                directory(&package, DISABLED, true)?;
            }
        }
        Err(error) => return Err(error),
    }
    package.sync_all()
}

pub(super) fn remove(
    home: &Path,
    name: &str,
    confirmation: &str,
    revision: &str,
) -> io::Result<()> {
    if !valid_component(name) || name.len() > 128 || confirmation != name || revision.len() != 64 {
        return Err(invalid());
    }
    let _lock = lock(home)?;
    let root = root(home)?;
    recover(&root)?;
    let package = directory(&root, name, false)?;
    if revision_dir(&package)? != revision {
        return Err(Error::other(
            "Plugin changed. Refresh before confirming removal.",
        ));
    }
    let removed = transaction_name(REMOVED);
    renameat(&root, name, &root, removed.as_str())?;
    root.sync_all()?;
    recover(&root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        sync::{Arc, Barrier},
    };

    fn files() -> BTreeMap<PathBuf, String> {
        BTreeMap::from([(PathBuf::from("commands/check.md"), "Review only".into())])
    }

    #[test]
    fn removal_requires_matching_confirmation_and_current_revision() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), false).unwrap();
        let package = home.path().join(".accordcode/plugins/demo");
        let before = revision(&package).unwrap();
        assert!(remove(home.path(), "demo", "", &before).is_err());
        assert!(remove(home.path(), "../demo", "../demo", &before).is_err());
        toggle(home.path(), "demo", true).unwrap();
        assert!(remove(home.path(), "demo", "demo", &before).is_err());
        let current = revision(&package).unwrap();
        fs::write(package.join("commands/check.md"), "Changed").unwrap();
        assert!(remove(home.path(), "demo", "demo", &current).is_err());
        remove(home.path(), "demo", "demo", &revision(&package).unwrap()).unwrap();
        assert!(!package.exists());
        assert!(
            fs::read_dir(home.path().join(".accordcode/plugins"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn recovery_cleans_only_reserved_transactions_and_never_exposes_partial_imports() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), false).unwrap();
        let base = home.path().join(".accordcode/plugins");
        fs::rename(base.join("demo"), base.join(".accordcode-removed-a-b-c")).unwrap();
        fs::create_dir(base.join(".accordcode-stage-a-b-c")).unwrap();
        fs::write(base.join(".accordcode-stage-a-b-c/partial"), "partial").unwrap();
        fs::create_dir(base.join(".accordcode-stage-human")).unwrap();
        assert!(crate::commands::installed_plugins(home.path()).is_empty());
        install(home.path(), "replacement", &files(), false).unwrap();
        assert!(!base.join(".accordcode-removed-a-b-c").exists());
        assert!(!base.join(".accordcode-stage-a-b-c").exists());
        assert!(base.join(".accordcode-stage-human").exists());
        assert!(base.join("replacement/.accordcode-disabled").is_dir());
    }

    #[test]
    fn malformed_writes_and_unsafe_storage_leave_existing_data_intact() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), false).unwrap();
        let base = home.path().join(".accordcode/plugins");
        let before = revision(&base.join("demo")).unwrap();
        for path in [
            "../escape.md",
            "/commands/a.md",
            "commands/../../escape.md",
            "hooks/run.js",
        ] {
            let bad = BTreeMap::from([(PathBuf::from(path), "bad".into())]);
            assert!(install(home.path(), "bad", &bad, false).is_err());
        }
        assert!(!base.join("bad").exists());
        assert_eq!(revision(&base.join("demo")).unwrap(), before);
        let outside = home.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "private").unwrap();
        symlink(&outside, base.join("link")).unwrap();
        assert!(toggle(home.path(), "link", true).is_err());
        assert!(remove(home.path(), "link", "link", &before).is_err());
        fs::set_permissions(&base, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(install(home.path(), "bad", &files(), false).is_err());
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "private");
    }

    #[test]
    fn package_links_cannot_be_read_enabled_or_removed() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), false).unwrap();
        let package = home.path().join(".accordcode/plugins/demo");
        let token = revision(&package).unwrap();
        let secret = home.path().join("secret");
        fs::write(&secret, "private").unwrap();
        symlink(&secret, package.join("commands/linked.md")).unwrap();
        assert!(
            read_file(&package.join("commands/linked.md"), 1024)
                .unwrap()
                .is_none()
        );
        assert!(revision(&package).is_err());
        assert!(toggle(home.path(), "demo", true).is_err());
        assert!(remove(home.path(), "demo", "demo", &token).is_err());
        fs::remove_file(package.join("commands/linked.md")).unwrap();
        fs::hard_link(&secret, package.join("commands/hard.md")).unwrap();
        assert!(
            read_file(&package.join("commands/hard.md"), 1024)
                .unwrap()
                .is_none()
        );
        assert!(revision(&package).is_err());
        assert_eq!(fs::read_to_string(secret).unwrap(), "private");
    }

    #[test]
    fn interrupted_cleanup_refuses_symlinks_and_retains_external_files() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), false).unwrap();
        let outside = home.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "private").unwrap();
        let transaction = home
            .path()
            .join(".accordcode/plugins/.accordcode-stage-a-b-c");
        symlink(&outside, &transaction).unwrap();
        assert!(toggle(home.path(), "demo", true).is_err());
        assert!(transaction.is_symlink());
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "private");
    }

    #[test]
    fn concurrent_installs_publish_one_complete_private_package() {
        let home = tempfile::tempdir().unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let outcomes: Vec<_> = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..8)
                .map(|_| {
                    let barrier = Arc::clone(&barrier);
                    let home = home.path();
                    scope.spawn(move || {
                        barrier.wait();
                        install(home, "demo", &files(), false)
                    })
                })
                .collect();
            jobs.into_iter().map(|job| job.join().unwrap()).collect()
        });
        assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
        let package = home.path().join(".accordcode/plugins/demo");
        assert_eq!(
            fs::read_to_string(package.join("commands/check.md")).unwrap(),
            "Review only"
        );
        assert_eq!(fs::metadata(&package).unwrap().mode() & 0o777, 0o700);
        assert_eq!(
            fs::metadata(package.join("commands/check.md"))
                .unwrap()
                .mode()
                & 0o777,
            0o600
        );
        assert!(package.join(DISABLED).is_dir());
    }

    #[test]
    fn legacy_disable_file_is_supported_and_lock_blocks_changes() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), true).unwrap();
        let package = home.path().join(".accordcode/plugins/demo");
        fs::write(package.join(DISABLED), "").unwrap();
        toggle(home.path(), "demo", false).unwrap();
        toggle(home.path(), "demo", true).unwrap();
        assert!(!package.join(DISABLED).exists());
        let _held = lock(home.path()).unwrap();
        assert!(toggle(home.path(), "demo", false).is_err());
        assert!(remove(home.path(), "demo", "demo", &revision(&package).unwrap()).is_err());
    }

    #[test]
    fn readonly_package_directories_fail_before_hiding_the_plugin() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), "demo", &files(), false).unwrap();
        let base = home.path().join(".accordcode/plugins");
        let package = base.join("demo");
        let token = revision(&package).unwrap();
        let commands = package.join("commands");
        fs::set_permissions(&commands, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(remove(home.path(), "demo", "demo", &token).is_err());
        assert!(package.is_dir());
        assert_eq!(
            fs::read_to_string(commands.join("check.md")).unwrap(),
            "Review only"
        );
        assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
        fs::set_permissions(commands, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
