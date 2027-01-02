package dev.accordcode.inference;

import java.math.BigDecimal;
import java.util.*;

/** Small strict JSON codec: no extensions, no duplicate keys, bounded depth. */
public final class Json {
    private static final int MAX_DEPTH = 64;
    private final String s;
    private int i;
    private Json(String s) { this.s = s; }

    public static Object parse(String text) {
        Json p = new Json(text);
        Object v = p.value(0);
        p.ws();
        if (p.i != p.s.length()) throw bad();
        return v;
    }
    private static IllegalArgumentException bad() { return new IllegalArgumentException("invalid JSON"); }
    private void ws() { while (i < s.length() && " \t\r\n".indexOf(s.charAt(i)) >= 0) i++; }
    private char peek() { if (i >= s.length()) throw bad(); return s.charAt(i); }
    private Object value(int depth) {
        if (depth > MAX_DEPTH) throw bad();
        ws();
        char c = peek();
        if (c == '{') {
            i++;
            Map<String, Object> m = new LinkedHashMap<>();
            ws();
            if (peek() == '}') { i++; return m; }
            while (true) {
                ws();
                if (peek() != '"') throw bad();
                String k = string();
                ws();
                if (peek() != ':') throw bad();
                i++;
                if (m.containsKey(k)) throw bad();
                m.put(k, value(depth + 1));
                ws();
                char d = peek(); i++;
                if (d == '}') return m;
                if (d != ',') throw bad();
            }
        }
        if (c == '[') {
            i++;
            List<Object> l = new ArrayList<>();
            ws();
            if (peek() == ']') { i++; return l; }
            while (true) {
                l.add(value(depth + 1));
                ws();
                char d = peek(); i++;
                if (d == ']') return l;
                if (d != ',') throw bad();
            }
        }
        if (c == '"') return string();
        if (s.startsWith("true", i)) { i += 4; return Boolean.TRUE; }
        if (s.startsWith("false", i)) { i += 5; return Boolean.FALSE; }
        if (s.startsWith("null", i)) { i += 4; return null; }
        int start = i;
        while (i < s.length() && "+-.eE0123456789".indexOf(s.charAt(i)) >= 0) i++;
        String n = s.substring(start, i);
        if (n.length() > 64 || !n.matches("-?(0|[1-9]\\d*)(\\.\\d+)?([eE][+-]?\\d+)?")) throw bad();
        return new BigDecimal(n);
    }
    private String string() {
        i++;
        StringBuilder b = new StringBuilder();
        while (true) {
            char c = peek(); i++;
            if (c == '"') return b.toString();
            if (c < 0x20) throw bad();
            if (c != '\\') { b.append(c); continue; }
            char e = peek(); i++;
            int k = "\"\\/bfnrt".indexOf(e);
            if (k >= 0) { b.append("\"\\/\b\f\n\r\t".charAt(k)); continue; }
            if (e != 'u' || i + 4 > s.length()) throw bad();
            String h = s.substring(i, i + 4);
            if (!h.matches("[0-9a-fA-F]{4}")) throw bad();
            b.append((char) Integer.parseInt(h, 16));
            i += 4;
        }
    }

    public static String write(Object v) { StringBuilder b = new StringBuilder(); write(v, b); return b.toString(); }
    private static void write(Object v, StringBuilder b) {
        if (v == null) b.append("null");
        else if (v instanceof String) quote((String) v, b);
        else if (v instanceof Number || v instanceof Boolean) b.append(v);
        else if (v instanceof Map) {
            b.append('{');
            String sep = "";
            for (Map.Entry<?, ?> e : ((Map<?, ?>) v).entrySet()) {
                b.append(sep); sep = ",";
                quote((String) e.getKey(), b); b.append(':'); write(e.getValue(), b);
            }
            b.append('}');
        } else if (v instanceof List) {
            b.append('[');
            String sep = "";
            for (Object o : (List<?>) v) { b.append(sep); sep = ","; write(o, b); }
            b.append(']');
        } else throw new IllegalArgumentException("unsupported type");
    }
    private static void quote(String s, StringBuilder b) {
        b.append('"');
        for (int k = 0; k < s.length(); k++) {
            char c = s.charAt(k);
            if (c == '"' || c == '\\') b.append('\\').append(c);
            else if (c < 0x20) b.append(String.format(Locale.ROOT, "\\u%04x", (int) c));
            else b.append(c);
        }
        b.append('"');
    }

    /** Ordered map literal: obj("k", v, ...). */
    public static Map<String, Object> obj(Object... kv) {
        Map<String, Object> m = new LinkedHashMap<>();
        for (int k = 0; k < kv.length; k += 2) m.put((String) kv[k], kv[k + 1]);
        return m;
    }
}
