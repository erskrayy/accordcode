# Native phone OAuth: audit and verification

## Helium input assessment

The provided implementation's strict JSON and PKCE primitives were reviewed and reused. Its production callback registry/trampoline was not integrated: it registered the production app URI scheme in every variant, cleared the pending route before verifying a callback, and introduced a second independent account registry. The proposed OpenAI/Google code did not verify signed OIDC ID tokens, audience, issuer, nonce and principal before saving credentials. A user-entered client ID alone is insufficient to register an Android app link. Google no longer supports custom URI redirects on Android in the documented installed-app flow. Anthropic consumer subscription OAuth is not offered.

Verified current official docs:
- https://openrouter.ai/docs/guides/overview/auth/oauth (localhost random port support, S256 mandatory, explicit state echo, key issuance and billing; no refresh)
- https://developers.openai.com/siwc/native-mobile (registered HTTPS mobile redirect, public client and signed identity validation)
- https://developers.openai.com/siwc/request-client-id (registered client and exact redirects)
- https://developers.google.com/identity/protocols/oauth2/native-app (Android redirect limitations).

## Integrated behavior

Explicit user-selected OpenRouter consent launches the installed browser, never a WebView. A new random loopback port and unpredictable callback path, a separate random state and S256 verifier are created for each attempt. A bounded GET listener is bound only to 127.0.0.1. Exact Host, route, state, optional issuer, unique callback fields and code syntax must match; invalid callbacks do not consume the attempt. A valid callback consumes it, closes listener, and exchanges the code only at the fixed HTTPS endpoint; HTTP redirect attempts are not followed. No authorization URL, code, verifier or key is logged. Cancellation closes both listener and active network exchange; process loss discards the in-memory attempt. The attempt expires in ten minutes. OpenRouter doesn't send state when consent is denied, so denied/browser-abandoned attempts time out or can be explicitly cancelled. No manifest-exported callback and no production app scheme registration.

The issued API key is not an ID token, so local labels are not treated as verified account identities. The user selects an actual provider account on the provider's page. The existing native PhoneChatStore registry creates the profile with a fixed OpenRouter API origin and chat-completions protocol; per-profile AES-256-GCM Android Keystore keys seal it with AAD binding profile UUID, provider, endpoint and protocol, then store the sealed payload inside the existing encrypted no-backup repository. No token is copied into Debian or a remote workspace. Existing profiles/history are untouched. Local sign-out deletes the local profile and per-profile key; remotely revoking the API key remains a separate user action at https://openrouter.ai/keys. No inference, account catalog or model request is initiated on sign-in.

Google and OpenAI native OAuth are not enabled in the supplied QA build because a deployment-specific registered and validated client/link configuration is absent. API key protocols remain available. No unsupported Anthropic consumer login, no official-client impersonation and no silent fallback to another credential.

## Verification

- JDK 21, --release 8 production classes compiled against Android API 35 (including real PhoneChatStore + PhoneChatRepository + Android host).
- OpenRouterOAuthFixture: 18 checks PASS; a genuine local TCP callback and local HTTP token exchange mocks exercise state mismatch followed by valid callback, wrong host/path/issuer, duplicate code, request one-shot, S256 verifier/challenge consistency, redirect rejection, cancellation.
- No real provider traffic, no real account, no paid inference, no physical Chrome/Keystore round trip. Android hardware-backed key behavior is not claimed.
