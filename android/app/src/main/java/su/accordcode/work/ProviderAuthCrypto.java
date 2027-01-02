package su.accordcode.work;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
import java.util.Arrays;
import java.util.Base64;

/** Cryptographic helpers for OAuth 2.0 / OIDC PKCE (RFC 7636) and constant-time checks. */
final class ProviderAuthCrypto {
    private static final SecureRandom RANDOM = new SecureRandom();
    private static final char[] HEX = "0123456789abcdef".toCharArray();

    private ProviderAuthCrypto() {}

    /** Generates a 43-char base64url (no padding) secret from 32 CSPRNG bytes. */
    static String randomToken() {
        byte[] bytes = new byte[32];
        RANDOM.nextBytes(bytes);
        try {
            return Base64.getUrlEncoder().withoutPadding().encodeToString(bytes);
        } finally {
            Arrays.fill(bytes, (byte) 0);
        }
    }

    /** Generates a 32-char lowercase hex opaque identifier from 16 CSPRNG bytes. */
    static String randomHexId() {
        byte[] bytes = new byte[16];
        RANDOM.nextBytes(bytes);
        char[] out = new char[bytes.length * 2];
        for (int i = 0; i < bytes.length; i++) {
            int v = bytes[i] & 0xFF;
            out[i * 2] = HEX[v >>> 4];
            out[i * 2 + 1] = HEX[v & 0x0F];
        }
        Arrays.fill(bytes, (byte) 0);
        return new String(out);
    }

    /** Computes RFC 7636 S256 code_challenge from a validated code_verifier. */
    static String pkceS256Challenge(String verifier) {
        if (!validCodeVerifier(verifier)) {
            throw new IllegalArgumentException("Invalid PKCE code_verifier.");
        }
        byte[] input = verifier.getBytes(StandardCharsets.US_ASCII);
        try {
            byte[] digest = MessageDigest.getInstance("SHA-256").digest(input);
            return Base64.getUrlEncoder().withoutPadding().encodeToString(digest);
        } catch (NoSuchAlgorithmException e) {
            throw new AssertionError("SHA-256 unavailable", e);
        } finally {
            Arrays.fill(input, (byte) 0);
        }
    }

    static boolean validCodeVerifier(String value) {
        if (value == null || value.length() < 43 || value.length() > 128) return false;
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            boolean ok = (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')
                || (c >= '0' && c <= '9') || c == '-' || c == '.' || c == '_' || c == '~';
            if (!ok) return false;
        }
        return true;
    }

    static boolean validCodeChallenge(String value) {
        if (value == null || value.length() != 43) return false;
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            boolean ok = (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z')
                || (c >= '0' && c <= '9') || c == '-' || c == '_';
            if (!ok) return false;
        }
        return true;
    }

    /** Constant-time UTF-8 equality check for state, issuer, and opaque identifiers. */
    static boolean constantTimeEquals(String expected, String actual) {
        if (expected == null || actual == null) return false;
        byte[] a = expected.getBytes(StandardCharsets.UTF_8);
        byte[] b = actual.getBytes(StandardCharsets.UTF_8);
        return MessageDigest.isEqual(a, b);
    }

    static void wipe(byte[] bytes) {
        if (bytes != null) Arrays.fill(bytes, (byte) 0);
    }

    static byte[] aad(String accountId, String providerId, String issuer) {
        if (accountId == null || providerId == null || issuer == null) {
            throw new IllegalArgumentException("Missing AAD binding metadata.");
        }
        return (accountId + "\n" + providerId + "\n" + issuer).getBytes(StandardCharsets.UTF_8);
    }
}
