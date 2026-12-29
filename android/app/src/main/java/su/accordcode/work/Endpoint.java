package su.accordcode.work;

import java.net.URI;
import java.net.URISyntaxException;
import java.net.URLEncoder;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/** The native client trusts exactly one explicitly chosen origin per workspace. */
final class Endpoint {
    final String origin;
    final boolean local;

    private Endpoint(String normalized, boolean local) {
        this.origin = normalized;
        this.local = local;
    }

    static Endpoint parse(String input) {
        URI uri;
        try {
            uri = new URI(input.trim());
        } catch (URISyntaxException | NullPointerException e) {
            throw new IllegalArgumentException("Enter a complete HTTPS address or 127.0.0.1 address.");
        }
        if (uri.getRawPath() == null || !(uri.getRawPath().isEmpty() || uri.getRawPath().equals("/"))
            || uri.getRawQuery() != null || uri.getRawFragment() != null) {
            throw new IllegalArgumentException("Use just the server origin: no path, query or fragment.");
        }
        String base = originOf(uri);
        return new Endpoint(base, "127.0.0.1".equals(uri.getHost()));
    }

    private static String originOf(URI uri) {
        String scheme = uri.getScheme(), host = uri.getHost();
        if (scheme == null || host == null || uri.getRawUserInfo() != null || uri.isOpaque()
            || host.endsWith(".") || uri.getPort() == 0 || uri.getPort() > 65535) {
            throw new IllegalArgumentException("Invalid server origin.");
        }
        scheme = scheme.toLowerCase(Locale.ROOT);
        host = host.toLowerCase(Locale.ROOT);
        if (!"https".equals(scheme) && !("http".equals(scheme) && "127.0.0.1".equals(host))) {
            throw new IllegalArgumentException("Remote servers require HTTPS. HTTP is only allowed for 127.0.0.1.");
        }
        String authority = host + (uri.getPort() < 0 ? "" : ":" + uri.getPort());
        if (!authority.equalsIgnoreCase(uri.getRawAuthority())) {
            throw new IllegalArgumentException("Ambiguous server authority.");
        }
        int port = uri.getPort();
        if (port == 443 && scheme.equals("https") || port == 80 && scheme.equals("http")) port = -1;
        return scheme + "://" + host + (port < 0 ? "" : ":" + port);
    }

    boolean contains(String url) {
        try {
            return origin.equals(originOf(new URI(url)));
        } catch (Exception e) {
            return false;
        }
    }

    String bootstrap(String token, String workspace) {
        // The existing frontend consumes the fragment then clears it; no token in the HTTP URL.
        return origin + "/#token=" + encode(token) + (workspace.isEmpty() ? "" : "&workspace=" + encode(workspace));
    }

    private static String encode(String value) {
        try {
            return URLEncoder.encode(value, StandardCharsets.UTF_8.name());
        } catch (java.io.UnsupportedEncodingException e) {
            throw new AssertionError(e);
        }
    }
}
