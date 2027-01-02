package su.accordcode.work;

import org.json.JSONObject;
import java.net.URL;
import java.net.HttpURLConnection;
import java.io.InputStream;
import java.io.ByteArrayOutputStream;
import java.io.OutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

/** Authentication is sent only to the selected exact origin. No redirect is followed. */
final class ApiClient {
    /** Status only, deliberately no arbitrary response body or redirect URL. */
    static final class HttpFailure extends IOException {
        final int status;
        HttpFailure(int status){
            super(status==401||status==403?"Authorization rejected. Check token, code or device approval.":"Server returned HTTP "+status+".");
            this.status=status;
        }
    }
    private final Endpoint endpoint;
    ApiClient(Endpoint endpoint) { this.endpoint = endpoint; }

    JSONObject get(String route, String token) throws Exception {
        return request("GET", route, token, null);
    }
    JSONObject post(String route, String token, JSONObject body) throws Exception {
        return request("POST", route, token, body);
    }

    JSONObject put(String route, String token, JSONObject body) throws Exception {
        return request("PUT", route, token, body);
    }

    /** Only the native editor for the app-owned local engine may request a preview. */
    JSONObject discover(String token,JSONObject draft) throws Exception {
        if(!endpoint.local || token==null || token.isEmpty())throw new IOException("Local Linux connection required.");
        return request("POST","/desktop/connections/discover",token,draft,true);
    }

    JSONObject verifyServer() throws Exception {
        JSONObject info = get("/version", null);
        if (!"accordcode".equals(info.optString("name")) || !"v1".equals(info.optString("api_version"))) {
            throw new IOException("This endpoint is not a compatible AccordCode server.");
        }
        return info;
    }

    private JSONObject request(String method, String route, String token, JSONObject body) throws Exception {
        return request(method,route,token,body,false);
    }
    private JSONObject request(String method,String route,String token,JSONObject body,boolean preview) throws Exception {
        String url = endpoint.origin + "/api/v1" + route;
        if (!endpoint.contains(url) || !route.startsWith("/")) throw new IOException("Invalid API route.");
        HttpURLConnection conn = (HttpURLConnection) new URL(url).openConnection(java.net.Proxy.NO_PROXY);
        conn.setRequestMethod(method);
        conn.setInstanceFollowRedirects(false);
        conn.setConnectTimeout(8000);
        if(preview)conn.setRequestProperty("X-AccordCode-Native","model-discovery");
        conn.setReadTimeout(preview || route.endsWith("/test") || route.endsWith("/oauth/openrouter/finish") ? 40000 : 8000);
        conn.setRequestProperty("Accept", "application/json");
        conn.setUseCaches(false);
        if (token != null) {
            requireToken(token);
            conn.setRequestProperty("Authorization", "Bearer " + token);
        }
        try {
            if (body != null) {
                byte[] bytes = body.toString().getBytes(StandardCharsets.UTF_8);
                conn.setDoOutput(true);
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setFixedLengthStreamingMode(bytes.length);
                try (OutputStream out = conn.getOutputStream()) { out.write(bytes); }
            }
            int status = conn.getResponseCode();
            if (status < 200 || status > 299) {
                // Do not relay arbitrary response bodies, redirects or URL-derived secrets to display/logs.
                throw new HttpFailure(status);
            }
            try (InputStream in = conn.getInputStream()) {
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                byte[] buffer = new byte[4096];
                for (int n; (n = in.read(buffer)) != -1;) {
                    if (out.size() + n > (preview?1024*1024:65536)) throw new IOException("Server response is too large.");
                    out.write(buffer, 0, n);
                }
                return new JSONObject(new String(out.toByteArray(), StandardCharsets.UTF_8));
            }
        } finally { conn.disconnect(); }
    }

    static void requireToken(String token) {
        if (token == null || token.length() < 1 || token.length() > 4096) throw new IllegalArgumentException("Missing or invalid server token.");
        for (int i = 0; i < token.length(); i++) {
            char c = token.charAt(i);
            if (c < 33 || c > 126) throw new IllegalArgumentException("Server token must be printable ASCII without spaces.");
        }
    }
}
