package su.accordcode.work;

import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

/** Minimal QMP shutdown protocol; only the private app-owned UNIX socket is used. */
final class QmpProtocol {
    private static JSONObject message(InputStream in) throws Exception {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        for (int n; (n = in.read()) != -1;) {
            if (n == '\n') return new JSONObject(new String(bytes.toByteArray(), StandardCharsets.UTF_8));
            if (bytes.size() >= 16384) throw new IOException("Invalid QMP reply");
            bytes.write(n);
        }
        throw new EOFException();
    }

    private static void command(InputStream in, OutputStream out, String name) throws Exception {
        out.write(("{\"execute\":\"" + name + "\"}\n").getBytes(StandardCharsets.UTF_8));
        out.flush();
        for (int i=0; i<12; i++) {
            JSONObject reply=message(in);
            if (reply.has("return")) return;
            if (reply.has("error")) throw new IOException("QMP command failed");
        }
        throw new IOException("No QMP reply");
    }

    static void powerdown(InputStream in, OutputStream out) throws Exception {
        if (!message(in).has("QMP")) throw new IOException("Invalid QMP greeting");
        command(in,out,"qmp_capabilities");
        command(in,out,"system_powerdown");
    }
}
