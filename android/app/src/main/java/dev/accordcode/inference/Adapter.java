package dev.accordcode.inference;

import dev.accordcode.inference.InferenceException.Kind;
import dev.accordcode.inference.Model.*;
import java.math.BigDecimal;
import java.util.*;

/** One protocol: builds the request, then consumes one streamed response. Single use. */
abstract class Adapter implements Sse.Sink {
    static final class Reply {
        String text = "", detail, replayJson;
        Status status;          // null when tool calls are to be executed
        final List<ToolCall> calls = new ArrayList<>();
        Usage usage;
    }

    final Guard guard;
    private final Listener listener;
    private final Guard.Stream textOut, reasoningOut;
    final StringBuilder text = new StringBuilder();
    final Reply reply = new Reply();
    String model, responseId, requestId;

    Adapter(Guard guard, Listener listener) {
        this.guard = guard; this.listener = listener;
        textOut = guard.new Stream(); reasoningOut = guard.new Stream();
    }

    abstract String path();
    abstract Map<String, Object> body(Request r, List<Message> history, String scope);
    abstract void event(String type, Map<String, Object> e);
    abstract boolean done();

    public final boolean data(String data) {
        Map<String, Object> e = map(parse(data));
        guard.check(e);
        event(str(e, "type"), e);
        return done();
    }
    final void emitText(String d) {
        text.append(d);
        String out = textOut.push(d);
        if (!out.isEmpty()) listener.onText(out);
    }
    final void emitReasoning(String d) {
        String out = reasoningOut.push(d);
        if (!out.isEmpty()) listener.onReasoning(out);
    }
    final Reply finish() {
        if (!done()) throw new InferenceException(Kind.TRUNCATED_STREAM);
        String a = textOut.flush(), b = reasoningOut.flush();
        if (!a.isEmpty()) listener.onText(a);
        if (!b.isEmpty()) listener.onReasoning(b);
        reply.text = text.toString();
        return reply;
    }
    final void usage(Map<String, Object> u, Long total, Long reasoning, Long cacheRead, Long cacheWrite) {
        reply.usage = new Usage(num(u.get("input_tokens")), num(u.get("output_tokens")), total, reasoning,
                cacheRead, cacheWrite, Json.write(u), model, responseId, requestId);
    }
    /** Adds a call after validating that the assembled arguments are a JSON object. */
    final Map<String, Object> call(String id, String name, String args) {
        if (guard.token(id) == null || name == null || !name.matches("[A-Za-z0-9_-]{1,64}")) throw malformed();
        for (ToolCall c : reply.calls) if (c.callId.equals(id)) throw malformed();
        Map<String, Object> parsed = map(parse(args.isEmpty() ? "{}" : args));
        guard.check(parsed);
        reply.calls.add(new ToolCall(id, name, Json.write(parsed)));
        return parsed;
    }

    static InferenceException malformed() { return new InferenceException(Kind.MALFORMED_STREAM); }
    static Object parse(String s) {
        try { return Json.parse(s); } catch (RuntimeException e) { throw malformed(); }
    }
    @SuppressWarnings("unchecked")
    static Map<String, Object> map(Object o) {
        if (!(o instanceof Map)) throw malformed();
        return (Map<String, Object>) o;
    }
    static String str(Map<String, Object> m, String k) {
        Object v = m.get(k);
        if (!(v instanceof String)) throw malformed();
        return (String) v;
    }
    static Long num(Object o) {
        if (o == null) return null;
        if (!(o instanceof BigDecimal)) throw malformed();
        try { return ((BigDecimal) o).longValueExact(); } catch (ArithmeticException e) { throw malformed(); }
    }
}
