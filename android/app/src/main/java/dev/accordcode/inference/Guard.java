package dev.accordcode.inference;

import java.util.*;

/** Detects the literal API key in provider- or tool-originated data. */
final class Guard {
    private final String key;
    Guard(String key) { this.key = key; }

    void check(Object v) {
        if (v instanceof String) {
            if (((String) v).contains(key)) throw new InferenceException(InferenceException.Kind.KEY_ECHO);
        } else if (v instanceof Map) {
            for (Map.Entry<?, ?> e : ((Map<?, ?>) v).entrySet()) { check(e.getKey()); check(e.getValue()); }
        } else if (v instanceof List) {
            for (Object o : (List<?>) v) check(o);
        }
    }
    /** Identifier safe to surface, or null. */
    String token(Object v) {
        if (!(v instanceof String)) return null;
        String s = (String) v;
        return s.matches("[A-Za-z0-9_.:-]{1,128}") && !s.contains(key) ? s : null;
    }
    String redact(String s) { return s.replace(key, "[redacted]"); }

    /** Holds back any tail that could be the start of the key, so split echoes never reach the UI. */
    final class Stream {
        private final StringBuilder pending = new StringBuilder();
        String push(String delta) {
            pending.append(delta);
            check(pending.toString());
            int hold = Math.min(pending.length(), key.length() - 1);
            while (hold > 0 && !key.startsWith(pending.substring(pending.length() - hold))) hold--;
            String out = pending.substring(0, pending.length() - hold);
            pending.delete(0, out.length());
            return out;
        }
        String flush() { String out = pending.toString(); pending.setLength(0); return out; }
    }
}
