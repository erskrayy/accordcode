# Linux real-terminal qualification

Testing uses a throwaway localhost OpenSSH server with generated test keys,
known-host pins and a dummy provider. It does not touch the user's
`~/.ssh`, real hosts or accounts.

The Linux QA run on Debian with Fish 4.0.2 covered the sanitized GUI login
PATH restoration, no socket or SSH config without grant, real OpenSSH
authentication with a disposable fixture key and alias, read-only SSH
config under host grant, wrong-host-key rejection, authorized interactive
local PTY and cross-turn stdin/stdout, cross-chat terminal isolation, and
cancelling descendant processes. Existing Desktop API, TUI PTY, settings
and transcript suites also passed. Native GTK/WebKit/Ayatana imports and
the actual desktop --version entry point passed.

The surrounding cloud runner denies AF_UNIX socket creation, so real
ssh-agent signing is not a passing result. The disposable non-root SSH
server also cannot create remote log-in accounting for a remote PTY; the
test uses real SSH stdin/stdout over a locally allocated PTY. The runner
cannot display a native GTK window or provide a real desktop Secret Service.
Physical Arch/Hyprland validation remains required.

On a trusted Linux desktop with Fish, OpenSSH client/server and Bubblewrap:
```sh
cargo build --locked -p accordcode
python3 tests/platform/test_linux_real_ssh.py --require-agent
python3 tests/platform/test_refactor_contract.py
python3 crates/cli/tests/pty_smoke.py
```
Use `--require-remote-pty` when the disposable server supports remote TTY
login accounting. Do not weaken host permissions to make tests pass.

An additional real Debian ARM64 guest run removed the outer cloud AF_UNIX
limitation by executing the matching fresh AArch64 engine in a disposable
QEMU TCG overlay, with the same fixture logic and Bash login profile.
Actual SSH-agent signing (no IdentityFile), pinned host key authentication,
remote SSH PTY with cross-turn typed input, readonly SSH config, wrong-key
rejection and scoped cancellation all passed. The QA overlay was separate
from the original provisioned disk and shut down after the test. This does
not substitute for the physical user's Arch desktop or their real SSH server.
Use `--login-shell bash` to exercise Bash as well as the default Fish.
