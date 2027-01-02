package dev.accordcode.inference;

/** Carries only a kind and sanitised identifiers: never bodies, messages, headers or causes. */
public final class InferenceException extends RuntimeException {
    public enum Kind {
        CONFIG, AUTH, PERMISSION, NOT_FOUND, INVALID_REQUEST, RATE_LIMITED, OVERLOADED, SERVER,
        REDIRECT, NETWORK, TLS, TIMEOUT, MALFORMED_STREAM, TRUNCATED_STREAM, UNSUPPORTED,
        PROVIDER_ERROR, KEY_ECHO, CANCELLED, TOOL_LOOP_LIMIT, BUSY
    }
    public final Kind kind;
    public final int httpStatus;
    public final String providerCode, requestId;
    public final Long retryAfterSeconds;

    InferenceException(Kind kind) { this(kind, 0, null, null, null); }
    InferenceException(Kind kind, int status, String code, String requestId, Long retryAfter) {
        super(kind.name() + (status > 0 ? " http=" + status : "") + (code != null ? " code=" + code : ""));
        this.kind = kind; this.httpStatus = status; this.providerCode = code;
        this.requestId = requestId; this.retryAfterSeconds = retryAfter;
    }
}
