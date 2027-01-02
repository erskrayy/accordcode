package dev.accordcode.inference;

import java.io.*;
import java.nio.charset.*;

/** Incremental SSE decoder. Events are dispatched on a blank line; an unterminated tail is dropped. */
final class Sse {
    interface Sink { /** returns true when the stream is logically complete */ boolean data(String data); }
    private static final int MAX_EVENT = 4 * 1024 * 1024, MAX_STREAM = 32 * 1024 * 1024;

    static boolean read(InputStream in, Sink sink) throws IOException {
        Reader r = new InputStreamReader(in, StandardCharsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT).onUnmappableCharacter(CodingErrorAction.REPORT));
        char[] buf = new char[4096];
        StringBuilder line = new StringBuilder(), data = new StringBuilder();
        boolean hasData = false, skipLf = false, first = true;
        long total = 0;
        int n;
        while ((n = r.read(buf)) != -1) {
            total += n;
            if (total > MAX_STREAM) throw malformed();
            for (int i = 0; i < n; i++) {
                char c = buf[i];
                if (first) { first = false; if (c == '\uFEFF') continue; }
                if (skipLf) { skipLf = false; if (c == '\n') continue; }
                if (c != '\r' && c != '\n') {
                    line.append(c);
                    if (line.length() > MAX_EVENT) throw malformed();
                    continue;
                }
                skipLf = c == '\r';
                if (line.length() == 0) {
                    if (hasData && sink.data(data.toString())) return true;
                    data.setLength(0);
                    hasData = false;
                } else {
                    String l = line.toString();
                    if (l.equals("data") || l.startsWith("data:")) {
                        String v = l.length() > 5 ? l.substring(5) : "";
                        if (v.startsWith(" ")) v = v.substring(1);
                        if (hasData) data.append('\n');
                        data.append(v);
                        hasData = true;
                        if (data.length() > MAX_EVENT) throw malformed();
                    }
                    line.setLength(0);
                }
            }
        }
        return false;
    }
    private static InferenceException malformed() {
        return new InferenceException(InferenceException.Kind.MALFORMED_STREAM);
    }
}
