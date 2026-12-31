package su.accordcode.work;

import java.util.Locale;

/** Locally started engines may use a token; remote clients must pair. */
final class ConnectionPolicy {
    static final String LOCAL_ORIGIN = "http://127.0.0.1:8787";

    // Only the unauthenticated, idempotent /version probe may use this budget.
    // HTTP responses (including denial), protocol errors and TLS failures are final.
    static long probeRetryMillis(Exception failure, int attempt) {
        if (attempt < 0 || attempt > 1 || !(failure instanceof java.net.ConnectException
                || failure instanceof java.net.UnknownHostException
                || failure instanceof java.net.NoRouteToHostException
                || failure instanceof java.net.SocketTimeoutException)) return -1;
        return attempt == 0 ? 300L : 900L;
    }

    static Endpoint address(String address, boolean pairing) {
        Endpoint endpoint = Endpoint.parse(address);
        if (!pairing && !endpoint.local)
            throw new IllegalArgumentException("Phone setup accepts only a local loopback address. Pair with PC/VPS for remote access.");
        return endpoint;
    }

    static String pairingCode(String raw) {
        String code = raw == null ? "" : raw.trim();
        if (!code.matches("[0-9a-fA-F]{8}"))
            throw new IllegalArgumentException("Enter the 8-character code generated on the PC or VPS.");
        return code.toLowerCase(Locale.ROOT);
    }

    static boolean paired(String origin, String role) {
        if ("device".equals(role)) return true;
        try { return !Endpoint.parse(origin).local; }
        catch (IllegalArgumentException invalid) { return true; }
    }

    static boolean supportsRole(boolean pairing, Endpoint endpoint, String role) {
        if (pairing || !endpoint.local) return "device".equals(role);
        return "admin".equals(role) || "device".equals(role);
    }
}
