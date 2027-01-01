//! Use the exact same pinned verifier and transaction as the Linux installer.
//! Embed it at compile time. Never import code from a checkout or download.
use accordcode_domain::{AccordError, Result};

const CLIENT: &str = concat!(
    "import sys, pathlib\n",
    "_embedded = (sys.argv[1], int(sys.argv[2]), sys.argv[3], pathlib.Path(sys.argv[4]))\n",
    "del sys.argv[1:5]\n",
    include_str!("../../../../desktop/release_client.py")
);

pub fn identity() -> (&'static str, &'static str) {
    (
        option_env!("ACCORDCODE_BUILD").unwrap_or("0"),
        option_env!("ACCORDCODE_REVISION").unwrap_or("development"),
    )
}

pub async fn command(args: &[String]) -> Result<()> {
    let binary = std::env::current_exe()
        .map_err(|_| AccordError::invalid("Cannot locate current executable"))?;
    let (build, revision) = identity();
    let status = tokio::process::Command::new("python3")
        .args([
            "-I",
            "-B",
            "-c",
            CLIENT,
            env!("CARGO_PKG_VERSION"),
            build,
            revision,
        ])
        .arg(binary)
        .args(args)
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|_| AccordError::invalid("Updates require Python 3.11+ and OpenSSL 3"))?;
    if !status.success() {
        return Err(AccordError::invalid("Update failed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_digest_only_and_untrusted_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("manifest.json");
        std::fs::write(&data, r#"{"version":"9.9.9","targets":{}}"#).unwrap();
        assert!(
            command(&[
                "--manifest".into(),
                data.display().to_string(),
                "--check".into()
            ])
            .await
            .is_err()
        );
        assert!(command(&["--source".into(), ".".into()]).await.is_err());
        assert!(command(&["--help".into()]).await.is_ok());
    }
}
