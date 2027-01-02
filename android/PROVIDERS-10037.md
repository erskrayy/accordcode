# AccordCode Android 10037 · native provider adapters

This is a phone-side update of the 10036 unified client. The shared encrypted
phone conversation and selected execution workspace (none/phone Debian/remote
PC) remain the same. The verified 10036 Debian image, engine, workspace API,
kernel and native payload remain byte-identical; no second Linux chat client
is introduced.

## Provider setup

In Settings / Provider connections → Add, choose:

- OpenAI-compatible Chat Completions, API key and exact base URL/model.
- Anthropic Messages, API key and exact base URL/model.
- OpenAI Responses, API key and exact base URL/model.
- OpenRouter browser authorization with explicit consent and PKCE S256.
  A user-controlled OpenRouter API key is created; it is billed to the chosen
  account and protected by a distinct profile-bound Android Keystore alias.
  OpenRouter's local label is not a verified principal identity. Removing the
  local profile does not revoke the provider key; the provider dashboard is
  where the owner may revoke it.

The provider model catalog is discovered where available; manual exact model
IDs remain supported. The same chat may select another provider/model after
explicit confirmation that prior conversation text will be sent to that model.
No provider credentials or chat history go to the attached execution-only
workspace. Native replay/opaque reasoning stays within its immutable turn,
protocol/model/account and is not shared across providers. Tool approval,
frozen args, exact selected workspace and cancellation are unchanged.
Provider-reported usage counts are displayed per response; absent values
are omitted, never estimated or combined as actual billing.

## OAuth support boundaries

- OpenRouter OAuth PKCE is documented and uses validated loopback callbacks:
  https://openrouter.ai/docs/guides/overview/auth/oauth
- Mobile Sign in with ChatGPT requires a registered public client and exact
  mobile HTTPS App Link/Universal Link with OIDC validation:
  https://developers.openai.com/siwc/native-mobile
- Google installed app OAuth no longer supports custom Android URI schemes:
  https://developers.google.com/identity/protocols/oauth2/native-app
- Do not impersonate Claude Code, Codex or any provider software, reuse
  proprietary browser cookies or claim a registered client that does not
  exist. ChatGPT/Google/Anthropic account OAuth is not enabled in this QA.
  Anthropic Messages with its appropriate API key is supported independently.

Security and mocked endpoint checks accompany the source. Real provider
authorization and physical Android runtime have not been tested.

## Upgrade

Stop Linux before installing the QA APK over 10036. Same app ID / signing
certificate, higher versionCode 10037. Do not uninstall or clear app data.
The 10036 guest and remote Workspace Host can be reused as-is.

## Rebuilding QA

Restore the exact 425 immutable runtime entries from the signed 10037 QA APK
with `python3 android/restore-qa-10037-payload.py <verified-10037.apk> .`.
Then use `android/build-qa-10037.sh` with the existing QA signing identity,
passphrase file and verified previous APK; no signing secrets are included.
The embedded Linux engine remains the 10036 engine.
