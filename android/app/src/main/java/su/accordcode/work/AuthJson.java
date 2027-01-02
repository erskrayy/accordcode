package su.accordcode.work;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Minimal strict RFC 8259 JSON parser and serializer with zero external dependencies.
 * Rejects duplicate object keys, trailing tokens, excessive nesting, and oversized inputs.
 */
final class AuthJson {
    private static final int MAX_DEPTH = 16;
    private static final int MAX_INPUT_CHARS = 262144;

    private final String src;
    private int pos;

    private AuthJson(String src) {
        this.src = src;
    }

    static Object parse(String input) {
        if (input == null || input.length() > MAX_INPUT_CHARS) {
            throw new IllegalArgumentException("JSON payload missing or too large.");
        }
        AuthJson parser = new AuthJson(input);
        parser.skipWs();
        Object value = parser.readValue(0);
        parser.skipWs();
        if (parser.pos != parser.src.length()) {
            throw new IllegalArgumentException("Unexpected trailing JSON content.");
        }
        return value;
    }

    @SuppressWarnings("unchecked")
    static Map<String, Object> parseObject(String input) {
        Object value = parse(input);
        if (!(value instanceof Map)) {
            throw new IllegalArgumentException("Expected JSON object.");
        }
        return (Map<String, Object>) value;
    }

    static String optString(Map<String, Object> map, String key) {
        Object value = map.get(key);
        return value instanceof String ? (String) value : null;
    }

    static Long optLong(Map<String, Object> map, String key) {
        Object value = map.get(key);
        if (value instanceof Number) {
            double d = ((Number) value).doubleValue();
            if (Double.isFinite(d) && d >= Long.MIN_VALUE && d <= Long.MAX_VALUE) {
                return Long.valueOf(((Number) value).longValue());
            }
        }
        return null;
    }

    static Boolean optBoolean(Map<String, Object> map, String key) {
        Object value = map.get(key);
        return value instanceof Boolean ? (Boolean) value : null;
    }

    @SuppressWarnings("unchecked")
    static List<Object> optArray(Map<String, Object> map, String key) {
        Object value = map.get(key);
        return value instanceof List ? (List<Object>) value : null;
    }

    static String stringify(Object value) {
        StringBuilder out = new StringBuilder();
        writeValue(value, out, 0);
        return out.toString();
    }

    @SuppressWarnings("unchecked")
    private static void writeValue(Object value, StringBuilder out, int depth) {
        if (depth > MAX_DEPTH) {
            throw new IllegalArgumentException("JSON nesting too deep.");
        }
        if (value == null) {
            out.append("null");
        } else if (value instanceof Boolean) {
            out.append(((Boolean) value).booleanValue() ? "true" : "false");
        } else if (value instanceof Number) {
            double d = ((Number) value).doubleValue();
            if (!Double.isFinite(d)) {
                throw new IllegalArgumentException("Non-finite JSON number.");
            }
            if (value instanceof Integer || value instanceof Long) {
                out.append(value.toString());
            } else {
                out.append(value.toString());
            }
        } else if (value instanceof String) {
            writeString((String) value, out);
        } else if (value instanceof Map) {
            out.append('{');
            boolean first = true;
            for (Map.Entry<Object, Object> entry : ((Map<Object, Object>) value).entrySet()) {
                if (!(entry.getKey() instanceof String)) {
                    throw new IllegalArgumentException("JSON object key must be string.");
                }
                if (!first) out.append(',');
                first = false;
                writeString((String) entry.getKey(), out);
                out.append(':');
                writeValue(entry.getValue(), out, depth + 1);
            }
            out.append('}');
        } else if (value instanceof List) {
            out.append('[');
            boolean first = true;
            for (Object item : (List<Object>) value) {
                if (!first) out.append(',');
                first = false;
                writeValue(item, out, depth + 1);
            }
            out.append(']');
        } else {
            throw new IllegalArgumentException("Unsupported JSON value type.");
        }
    }

    private static void writeString(String s, StringBuilder out) {
        out.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"': out.append("\\\""); break;
                case '\\': out.append("\\\\"); break;
                case '\b': out.append("\\b"); break;
                case '\f': out.append("\\f"); break;
                case '\n': out.append("\\n"); break;
                case '\r': out.append("\\r"); break;
                case '\t': out.append("\\t"); break;
                default:
                    if (c < 0x20) {
                        out.append(String.format("\\u%04x", Integer.valueOf(c)));
                    } else {
                        out.append(c);
                    }
            }
        }
        out.append('"');
    }

    private void skipWs() {
        while (pos < src.length()) {
            char c = src.charAt(pos);
            if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
                pos++;
            } else {
                break;
            }
        }
    }

    private Object readValue(int depth) {
        if (depth > MAX_DEPTH) {
            throw new IllegalArgumentException("JSON nesting too deep.");
        }
        skipWs();
        if (pos >= src.length()) {
            throw new IllegalArgumentException("Unexpected end of JSON.");
        }
        char c = src.charAt(pos);
        if (c == '{') return readObject(depth + 1);
        if (c == '[') return readArray(depth + 1);
        if (c == '"') return readString();
        if (c == 't') return readLiteral("true", Boolean.TRUE);
        if (c == 'f') return readLiteral("false", Boolean.FALSE);
        if (c == 'n') return readLiteral("null", null);
        if (c == '-' || (c >= '0' && c <= '9')) return readNumber();
        throw new IllegalArgumentException("Unexpected JSON token.");
    }

    private Map<String, Object> readObject(int depth) {
        pos++; // '{'
        Map<String, Object> map = new LinkedHashMap<>();
        skipWs();
        if (pos < src.length() && src.charAt(pos) == '}') {
            pos++;
            return map;
        }
        while (true) {
            skipWs();
            if (pos >= src.length() || src.charAt(pos) != '"') {
                throw new IllegalArgumentException("Expected JSON object key.");
            }
            String key = readString();
            skipWs();
            if (pos >= src.length() || src.charAt(pos) != ':') {
                throw new IllegalArgumentException("Expected ':' after JSON object key.");
            }
            pos++;
            Object value = readValue(depth);
            if (map.containsKey(key)) {
                throw new IllegalArgumentException("Duplicate JSON object key.");
            }
            map.put(key, value);
            skipWs();
            if (pos >= src.length()) {
                throw new IllegalArgumentException("Unterminated JSON object.");
            }
            char sep = src.charAt(pos++);
            if (sep == '}') return map;
            if (sep != ',') {
                throw new IllegalArgumentException("Expected ',' or '}' in JSON object.");
            }
        }
    }

    private List<Object> readArray(int depth) {
        pos++; // '['
        List<Object> list = new ArrayList<>();
        skipWs();
        if (pos < src.length() && src.charAt(pos) == ']') {
            pos++;
            return list;
        }
        while (true) {
            list.add(readValue(depth));
            skipWs();
            if (pos >= src.length()) {
                throw new IllegalArgumentException("Unterminated JSON array.");
            }
            char sep = src.charAt(pos++);
            if (sep == ']') return list;
            if (sep != ',') {
                throw new IllegalArgumentException("Expected ',' or ']' in JSON array.");
            }
        }
    }

    private String readString() {
        pos++; // '"'
        StringBuilder out = new StringBuilder();
        while (pos < src.length()) {
            char c = src.charAt(pos++);
            if (c == '"') return out.toString();
            if (c < 0x20) {
                throw new IllegalArgumentException("Unescaped control character in JSON string.");
            }
            if (c == '\\') {
                if (pos >= src.length()) {
                    throw new IllegalArgumentException("Unterminated JSON escape.");
                }
                char esc = src.charAt(pos++);
                switch (esc) {
                    case '"': out.append('"'); break;
                    case '\\': out.append('\\'); break;
                    case '/': out.append('/'); break;
                    case 'b': out.append('\b'); break;
                    case 'f': out.append('\f'); break;
                    case 'n': out.append('\n'); break;
                    case 'r': out.append('\r'); break;
                    case 't': out.append('\t'); break;
                    case 'u':
                        if (pos + 4 > src.length()) {
                            throw new IllegalArgumentException("Invalid JSON unicode escape.");
                        }
                        String hex = src.substring(pos, pos + 4);
                        pos += 4;
                        try {
                            out.append((char) Integer.parseInt(hex, 16));
                        } catch (NumberFormatException e) {
                            throw new IllegalArgumentException("Invalid JSON unicode escape.");
                        }
                        break;
                    default:
                        throw new IllegalArgumentException("Invalid JSON escape.");
                }
            } else {
                out.append(c);
            }
        }
        throw new IllegalArgumentException("Unterminated JSON string.");
    }

    private Object readLiteral(String literal, Object value) {
        if (!src.startsWith(literal, pos)) {
            throw new IllegalArgumentException("Invalid JSON literal.");
        }
        pos += literal.length();
        return value;
    }

    private Number readNumber() {
        int start = pos;
        if (src.charAt(pos) == '-') pos++;
        if (pos >= src.length()) throw new IllegalArgumentException("Invalid JSON number.");
        char first = src.charAt(pos);
        if (first == '0') {
            pos++;
        } else if (first >= '1' && first <= '9') {
            while (pos < src.length() && isDigit(src.charAt(pos))) pos++;
        } else {
            throw new IllegalArgumentException("Invalid JSON number.");
        }
        boolean isFloat = false;
        if (pos < src.length() && src.charAt(pos) == '.') {
            isFloat = true;
            pos++;
            int fracStart = pos;
            while (pos < src.length() && isDigit(src.charAt(pos))) pos++;
            if (pos == fracStart) throw new IllegalArgumentException("Invalid JSON fraction.");
        }
        if (pos < src.length() && (src.charAt(pos) == 'e' || src.charAt(pos) == 'E')) {
            isFloat = true;
            pos++;
            if (pos < src.length() && (src.charAt(pos) == '+' || src.charAt(pos) == '-')) pos++;
            int expStart = pos;
            while (pos < src.length() && isDigit(src.charAt(pos))) pos++;
            if (pos == expStart) throw new IllegalArgumentException("Invalid JSON exponent.");
        }
        String token = src.substring(start, pos);
        try {
            if (!isFloat) {
                return Long.valueOf(Long.parseLong(token));
            }
        } catch (NumberFormatException ignored) {
            // Fall through to Double for huge integers.
        }
        try {
            double d = Double.parseDouble(token);
            if (!Double.isFinite(d)) throw new IllegalArgumentException("Non-finite JSON number.");
            return Double.valueOf(d);
        } catch (NumberFormatException e) {
            throw new IllegalArgumentException("Invalid JSON number.");
        }
    }

    private static boolean isDigit(char c) {
        return c >= '0' && c <= '9';
    }
}
