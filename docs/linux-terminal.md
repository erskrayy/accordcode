# Linux terminal execution

The shell now recovers the user's exported login environment using the validated
login shell from `$SHELL` or passwd, with a 3 second bound, NUL-delimited output
and 1 MiB cap. Shell startup banners are discarded. The application does not
mutate process-global environment or send raw environment values to the model.
The exported path, user/home, XDG directory settings, locale and common
toolchain variables are admitted; provider credentials, arbitrary environment
variables, loader hooks and desktop service sockets are intentionally excluded.
Bash commands use Bash syntax regardless of the user's preferred shell; a
CLI interactive shell without a command uses the login shell, including aliases.
A sandboxed interactive shell intentionally does not read arbitrary profile
files. Shell aliases are not exported environment variables.

## Desktop and SSH

Ordinary local GTK Desktop sessions automatically expose read-only user-owned
`bin` and `shims` PATH directories plus known read-only Rustup, NVM, Pyenv, npm, pnpm, UV, SDKMAN, mise and asdf runtime installation roots in their workspace sandbox. Arbitrarily
located toolchain runtime files still require an explicit additional directory
or local compatible installation. The Open project dialog has an unchecked
option to grant the local workspace access to the owner's SSH agent and SSH
config. Alternatively use `accordcode-desktop --host-environment` on a trusted
project, or `accordcode --sandbox workspace-write --host-environment` for CLI.
Changing a running Desktop workspace's grant requires closing it first (Quit
from the tray closes the last hidden workspace). This does not authorize paired
devices, plan mode, or `--no-network` to reach the socket.
The owned Unix socket is validated and individually remapped into the sandbox;
no private key is copied, no host runtime directory is mounted, and restricted
workspaces only bind existing owned `~/.ssh/config` and known_hosts files
read-only. Include directives and arbitrary private key paths outside the
sandbox remain unavailable. Normal host-key verification remains enabled; new host keys must be verified by the user and added via their trusted SSH client. Use a pre-unlocked SSH agent; never send passwords,
OTP codes or private keys in tool arguments. The base sandbox remains required:
Bubblewrap must be installed and working; no unsafe fallback is used. Linux
util-linux's `script` executable is required for PTY mode.

## Host SSH without sharing keys

A trusted local Desktop workspace can use the dedicated `ssh_remote` tool in
Confirm edits or Auto, even when the ordinary workspace shell intentionally
does not have access to `~/.ssh` or `SSH_AUTH_SOCK`. Every action requires a
separate one-time confirmation; remembered allow rules never authorize it.
CLI users explicitly opt in with `--host-environment`. Paired devices,
non-loopback host-environment servers, read-only / Plan, and no-network
sessions cannot use it.

1. `{"action":"list_aliases"}` asks permission to return only literal `Host`
   names from the primary owned `~/.ssh/config`. It does not connect, resolve
   wildcards, evaluate `Match`, recurse through `Include`, read identity files
   or report config values. If an alias lives in an included/system config,
   provide its name (not a key or password).
2. `{"action":"run","host":"vps","command":"uptime"}` asks permission for
   this exact destination and remote command (including multiline scripts/heredocs), and launches the fixed host
   OpenSSH executable with ordinary owner rights and no-new-privileges.
   It uses the owner's existing trusted SSH configuration (which may run
   user-configured ProxyCommand / Match helpers) and existing authentication.
   It never grants access to the private key files or socket to the model's
   workspace shell. A remote account's own permissions apply.
3. Host-key checking is strict, unknown or changed keys fail closed; verify
   the server in your trusted terminal first. The route is noninteractive:
   unlock passphrase-protected keys in your existing SSH agent beforehand.
   Do not copy private keys into a project, pass passwords in tool inputs, or
   disable host verification. ForwardAgent, X11, tunnels, connection reuse,
   local commands and remote TTY allocation are disabled for this route.

Ordinary network-enabled shell and MCP sandboxes also mount public system CA
stores read-only, including Arch's `/etc/ca-certificates/extracted` (targets
of symlinks in `/etc/ssl/certs`). HTTPS verification is not weakened.

## Tool interface

The existing `bash` tool remains the workspace shell authorization boundary:

- `{"command":"test -t 0 && printf 'ready\\n'"}`: default real PTY, merged stdout
  and stderr, streamed chunks. Use `tty:false` for noninteractive separate
  stdout/stderr pipes.
- `{"command":"make all","background":true}`: returns a turn-local numeric
  job_id. Use `status`, `wait`, or `cancel` before finishing the turn. Uncollected
  background jobs are cancelled on turn end.
- `{"command":"ssh trusted-host","interactive":true}`: returns job_id of a live
  terminal. Use `{"job_id":1000001,"action":"read"}` for recent output,
  `{"job_id":1000001,"action":"write","text":"pwd\\n"}` to queue input, then
  `wait` or `cancel`. IDs are scoped to the same chat, workspace and tool access
  policy. Input is a normal tool interaction, not a secure password prompt.
  A session has a 30-minute hard ceiling. There are at most four interactive
  terminals per scope and sixteen per process. Session archive/cancellation and
  process exit stop them. Reopening the app does not restore live OS processes.

PTY uses util-linux `script --quiet --flush --return` within Bubblewrap's own
PID namespace, with a fixed 120×30 initial terminal geometry. There is no full
terminal-emulator canvas, direct user-keystroke forwarding, or dynamic resize in
this patch; PTY input/output is through the model's authorized tool actions.
Command cancellation and deadlines signal process groups and the namespace,
not just the top shell. Temporary full logs use mode 0600, with 64 MiB maximum
per command and at most ~28,000 bytes of model-visible output. Larger logs
include a local path; restricted file tools cannot silently read host /tmp
outside workspace policy. Inspect or remove logs as the local user.
