use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use accordcode_domain::{AccordError, Result, SecretRef, SecretStore, SecretValue};
use zeroize::Zeroizing;

use crate::store::storage_error;

const MAX_KEY_BYTES: usize = 8191;
const MAX_RECORD_BYTES: usize = 128 * 1024;
// OAuth records are compact base64url-encoded JSON; never return a refresh token
// through the generic API-key lease interface.
pub(crate) fn validate_for_ref(reference: &SecretRef, value: &SecretValue) -> Result<()> {
    if !reference.as_str().starts_with("siwc-") {
        return validate_key(value);
    }
    let bytes = value.expose();
    if bytes.is_empty()
        || bytes.len() > MAX_RECORD_BYTES
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(storage_error("Invalid protected account record"));
    }
    Ok(())
}

pub(crate) fn validate_key(value: &SecretValue) -> Result<()> {
    if value.expose().is_empty()
        || value.expose().len() > MAX_KEY_BYTES
        || !value.expose().iter().all(u8::is_ascii_graphic)
    {
        return Err(AccordError::invalid(
            "API key must contain 1–8191 printable ASCII bytes without whitespace",
        ));
    }
    Ok(())
}

pub struct SecretToolStore {
    program: PathBuf,
    metadata_program: PathBuf,
    application: &'static str,
    label: &'static str,
}

impl Default for SecretToolStore {
    fn default() -> Self {
        Self {
            program: PathBuf::from("/usr/bin/secret-tool"),
            metadata_program: PathBuf::from("/usr/bin/gdbus"),
            application: "accordcode",
            label: "--label=AccordCode API key",
        }
    }
}

struct ToolOutput {
    status: ExitStatus,
    stdout: Zeroizing<Vec<u8>>,
    stderr: Zeroizing<Vec<u8>>,
}

impl SecretToolStore {
    pub fn mcp() -> Self {
        Self {
            application: "accordcode-mcp",
            label: "--label=AccordCode MCP credential",
            ..Self::default()
        }
    }
    fn execute(
        &self,
        action: &str,
        reference: &SecretRef,
        value: Option<&SecretValue>,
    ) -> Result<ToolOutput> {
        let mut command = Command::new(&self.program);
        command.arg(action);
        if action == "store" {
            command.arg(self.label);
        }
        command.args([
            "application",
            self.application,
            "reference",
            reference.as_str(),
        ]);
        Self::run(command, value)
    }

    fn absent(&self, reference: &SecretRef) -> Result<bool> {
        let mut command = Command::new(&self.metadata_program);
        command
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.secrets",
                "--object-path",
                "/org/freedesktop/secrets",
                "--method",
                "org.freedesktop.Secret.Service.SearchItems",
                "--timeout",
                "5",
            ])
            .arg(format!(
                "{{'application': '{}', 'reference': '{}'}}",
                self.application,
                reference.as_str()
            ));
        let output = Self::run(command, None)?;
        if !output.status.success() {
            return Err(Self::failed());
        }
        Ok(output.stdout.as_slice() == b"(@ao [], @ao [])\n")
    }

    fn run(mut command: Command, value: Option<&SecretValue>) -> Result<ToolOutput> {
        let unavailable = || {
            storage_error(
                "Secure Secret Service is unavailable, locked, denied or timed out; configure an OS keyring; plaintext fallback is disabled",
            )
        };
        command
            .env_remove("SECRET_BACKEND")
            .env_remove("SECRET_FILE_TEST_PASSWORD")
            .stdin(if value.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|_| unavailable())?;
        // Drain output while the child is running: legitimate multi-token
        // records may exceed a kernel pipe buffer. Keep the same hard deadline.
        fn capture(
            input: impl Read + Send + 'static,
        ) -> thread::JoinHandle<std::io::Result<Zeroizing<Vec<u8>>>> {
            thread::spawn(move || {
                let mut out = Zeroizing::new(Vec::new());
                input
                    .take((MAX_RECORD_BYTES + 2) as u64)
                    .read_to_end(&mut out)?;
                Ok(out)
            })
        }
        let stdout = capture(child.stdout.take().ok_or_else(unavailable)?);
        let stderr = capture(child.stderr.take().ok_or_else(unavailable)?);
        let writer = value.map(|v| {
            let bytes = Zeroizing::new(v.expose().to_vec());
            let mut pipe = child.stdin.take().expect("piped credential input");
            thread::spawn(move || pipe.write_all(&bytes))
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(unavailable());
                }
            }
        };
        if let Some(writer) = writer {
            writer
                .join()
                .ok()
                .and_then(|r| r.ok())
                .ok_or_else(unavailable)?;
        }
        let stdout = stdout
            .join()
            .ok()
            .and_then(|r| r.ok())
            .ok_or_else(unavailable)?;
        let stderr = stderr
            .join()
            .ok()
            .and_then(|r| r.ok())
            .ok_or_else(unavailable)?;
        Ok(ToolOutput {
            status,
            stdout,
            stderr,
        })
    }

    fn failed() -> accordcode_domain::AccordError {
        storage_error(
            "Secure Secret Service operation failed; unlock/configure the OS keyring; plaintext fallback is disabled",
        )
    }
}

impl SecretStore for SecretToolStore {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>> {
        let output = self.execute("lookup", reference, None)?;
        if output.status.code() == Some(1) && output.stderr.is_empty() && output.stdout.is_empty() {
            if self.absent(reference)? {
                return Ok(None);
            }
            return Err(storage_error(
                "Secure-store key exists but is locked or unreadable",
            ));
        }
        if !output.status.success() {
            return Err(Self::failed());
        }
        let value = SecretValue::from_bytes(output.stdout.to_vec())
            .map_err(|_| storage_error("Secure store returned an invalid API key"))?;
        validate_for_ref(reference, &value)
            .map_err(|_| storage_error("Secure store returned an invalid API key"))?;
        Ok(Some(value))
    }

    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()> {
        validate_for_ref(reference, value)?;
        if !self
            .execute("store", reference, Some(value))?
            .status
            .success()
        {
            return Err(Self::failed());
        }
        Ok(())
    }

    fn delete(&self, reference: &SecretRef) -> Result<()> {
        let output = self.execute("clear", reference, None)?;
        if output.status.success()
            || (output.status.code() == Some(1)
                && output.stderr.is_empty()
                && output.stdout.is_empty())
        {
            if !self.absent(reference)? {
                return Err(storage_error(
                    "Secure-store deletion could not be confirmed; cleanup remains pending",
                ));
            }
            Ok(())
        } else {
            Err(Self::failed())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn helper_uses_pipes_and_redacts_errors() {
        let directory =
            std::env::temp_dir().join(format!("accordcode-helper-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let program = directory.join("helper");
        let script = r#"#!/bin/sh
case "$1" in
    store)
        test "$#" -eq 6 || exit 2
        test "$3" = application || exit 2
        test "$(cat)" = dummy-pipe-secret || exit 2
        printf 'dummy-pipe-secret' >&2
        exit 3
        ;;
    lookup) exit 1 ;;
    clear) exit 0 ;;
    call) printf '(@ao [], @ao [])\n' ;;
esac
"#;
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let store = SecretToolStore {
            program: program.clone(),
            metadata_program: program.clone(),
            ..SecretToolStore::default()
        };
        let reference = SecretRef::try_from("test-reference".to_owned()).unwrap();
        let secret = SecretValue::from_bytes(b"dummy-pipe-secret".to_vec()).unwrap();
        assert_eq!(
            store
                .execute("store", &reference, Some(&secret))
                .unwrap()
                .status
                .code(),
            Some(3)
        );
        let error = store.write(&reference, &secret).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("dummy-pipe-secret"));
        assert!(store.read(&reference).unwrap().is_none());
        store.delete(&reference).unwrap();
        fs::write(&program, "#!/bin/sh\nprintf 'dummy-pipe-secret'\n").unwrap();
        assert_eq!(
            store.read(&reference).unwrap().unwrap().expose(),
            secret.expose()
        );
        assert!(store.delete(&reference).is_err());
        fs::write(&program, "#!/bin/sh\nprintf 'dummy-pipe-secret\\n'\n").unwrap();
        assert!(store.read(&reference).is_err());
        fs::write(&program, "#!/bin/sh\ncase \"$1\" in\ncall) printf \"(@ao [], [objectpath '/locked/item'])\\n\" ;;\n*) exit 1 ;;\nesac\n").unwrap();
        assert!(
            store
                .read(&reference)
                .unwrap_err()
                .message
                .contains("locked")
        );
        assert!(store.delete(&reference).is_err());
        let absent = SecretToolStore {
            program: directory.join("absent"),
            metadata_program: directory.join("absent"),
            ..SecretToolStore::default()
        };
        assert!(
            absent
                .write(&reference, &secret)
                .unwrap_err()
                .message
                .contains("plaintext fallback is disabled")
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
