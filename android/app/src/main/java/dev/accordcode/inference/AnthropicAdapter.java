package dev.accordcode.inference;

import dev.accordcode.inference.InferenceException.Kind;
import dev.accordcode.inference.Model.*;
import java.util.*;
import static dev.accordcode.inference.Json.obj;

final class AnthropicAdapter extends Adapter {
    private final List<Map<String, Object>> blocks = new ArrayList<>();
    private final List<StringBuilder> buffers = new ArrayList<>();
    private final Map<String, Object> usage = new LinkedHashMap<>();
    private int open = -1;
    private boolean started, stopped;
    private String stop;

    AnthropicAdapter(Guard g, Listener l) { super(g, l); }
    String path() { return "/v1/messages"; }
    boolean done() { return stopped; }

    Map<String, Object> body(Request r, List<Message> history, String scope) {
        List<Object> messages = new ArrayList<>();
        String lastRole = null;
        List<Object> content = null;
        for (Message m : history) {
            String role = m.role == Role.ASSISTANT ? "assistant" : "user";
            List<Object> add = new ArrayList<>();
            if (m.role == Role.TOOL) {
                add.add(obj("type", "tool_result", "tool_use_id", m.toolCallId, "content", m.text,
                        "is_error", m.toolError));
            } else if (m.replayJson != null && scope.equals(m.replayScope)) {
                add.addAll((List<?>) Json.parse(m.replayJson));
            } else {
                if (!m.text.isEmpty()) add.add(obj("type", "text", "text", m.text));
                for (ToolCall c : m.toolCalls)
                    add.add(obj("type", "tool_use", "id", c.callId, "name", c.name,
                            "input", Json.parse(c.argumentsJson)));
            }
            if (add.isEmpty()) continue;
            if (!role.equals(lastRole)) {
                content = new ArrayList<>();
                messages.add(obj("role", role, "content", content));
                lastRole = role;
            }
            content.addAll(add);
        }
        Map<String, Object> b = obj("model", r.model, "max_tokens", r.maxOutputTokens, "stream", true,
                "messages", messages);
        if (r.system != null) b.put("system", r.system);
        if (r.reasoningEffort != null) b.put("output_config", obj("effort", r.reasoningEffort));
        if (!r.tools.isEmpty()) {
            List<Object> tools = new ArrayList<>();
            for (ToolSpec t : r.tools)
                tools.add(obj("name", t.name, "description", t.description, "input_schema", t.schema));
            b.put("tools", tools);
        }
        return b;
    }

    void event(String type, Map<String, Object> e) {
        if (type.equals("error")) {
            String code = guard.token(map(e.get("error")).get("type"));
            Kind k = "overloaded_error".equals(code) ? Kind.OVERLOADED
                    : "rate_limit_error".equals(code) ? Kind.RATE_LIMITED : Kind.PROVIDER_ERROR;
            throw new InferenceException(k, 0, code, requestId, null);
        }
        switch (type) {
            case "message_start": {
                if (started) throw malformed();
                started = true;
                Map<String, Object> m = map(e.get("message"));
                model = guard.token(m.get("model"));
                responseId = guard.token(m.get("id"));
                if (m.get("usage") != null) usage.putAll(map(m.get("usage")));
                break;
            }
            case "content_block_start": {
                if (!started || open >= 0 || stop != null || num(e.get("index")) == null
                        || num(e.get("index")) != blocks.size()) throw malformed();
                Map<String, Object> b = new LinkedHashMap<>(map(e.get("content_block")));
                String t = str(b, "type");
                if (!t.equals("text") && !t.equals("thinking") && !t.equals("redacted_thinking")
                        && !t.equals("tool_use")) throw new InferenceException(Kind.UNSUPPORTED);
                open = blocks.size();
                blocks.add(b);
                buffers.add(new StringBuilder());
                if (t.equals("text")) { buffers.get(open).append(str(b, "text")); emitText(str(b, "text")); }
                if (t.equals("thinking")) { buffers.get(open).append(str(b, "thinking")); emitReasoning(str(b, "thinking")); }
                break;
            }
            case "content_block_delta": {
                checkOpen(e);
                Map<String, Object> d = map(e.get("delta"));
                String t = str(d, "type"), block = str(blocks.get(open), "type");
                if (t.equals("text_delta") && block.equals("text")) {
                    String s = str(d, "text"); buffers.get(open).append(s); emitText(s);
                } else if (t.equals("thinking_delta") && block.equals("thinking")) {
                    String s = str(d, "thinking"); buffers.get(open).append(s); emitReasoning(s);
                } else if (t.equals("signature_delta") && block.equals("thinking")) {
                    blocks.get(open).put("signature", str(d, "signature"));
                } else if (t.equals("input_json_delta") && block.equals("tool_use")) {
                    buffers.get(open).append(str(d, "partial_json"));
                } else if (!t.equals("citations_delta")) throw malformed();
                break;
            }
            case "content_block_stop": {
                checkOpen(e);
                Map<String, Object> b = blocks.get(open);
                String t = str(b, "type");
                if (t.equals("text") || t.equals("thinking")) b.put(t, buffers.get(open).toString());
                guard.check(buffers.get(open).toString());
                open = -1;
                break;
            }
            case "message_delta": {
                if (!started || open >= 0) throw malformed();
                Map<String, Object> d = map(e.get("delta"));
                if (d.get("stop_reason") != null) {String next=str(d,"stop_reason");if(stop!=null&&!stop.equals(next))throw malformed();stop=next;}
                if (d.get("stop_details") != null) reply.detail = guard.token(map(d.get("stop_details")).get("category"));
                if (e.get("usage") != null) usage.putAll(map(e.get("usage")));
                break;
            }
            case "message_stop": complete(); break;
            default: break; // ping and future event types
        }
    }
    private void checkOpen(Map<String, Object> e) {
        Long i = num(e.get("index"));
        if (open < 0 || i == null || i != open) throw malformed();
    }

    private void complete() {
        if (!started || open >= 0 || stop == null) throw malformed();
        switch (stop) {
            case "tool_use": case "end_turn": case "stop_sequence": break;
            case "refusal": reply.status = Status.REFUSED; break;
            case "max_tokens": case "model_context_window_exceeded":
                reply.status = Status.OUTPUT_LIMIT; reply.detail = guard.token(stop); break;
            case "pause_turn": reply.status = Status.PAUSED; break;
            default: throw new InferenceException(Kind.UNSUPPORTED);
        }
        if (reply.status == null) {
            for (int i = 0; i < blocks.size(); i++) {
                Map<String, Object> b = blocks.get(i);
                if (str(b, "type").equals("tool_use")) {
                    String args = buffers.get(i).toString();
                    b.put("input", call(str(b, "id"), str(b, "name"),
                            args.isEmpty() ? Json.write(map(b.get("input"))) : args));
                }
            }
            if (stop.equals("tool_use") == reply.calls.isEmpty()) throw malformed();
            if (reply.calls.isEmpty()) reply.status = Status.COMPLETED;
        }
        List<Object> replay = new ArrayList<>();
        for (Map<String, Object> b : blocks)
            if (!(str(b, "type").equals("text") && str(b, "text").isEmpty())) replay.add(b);
        guard.check(replay);
        reply.replayJson = Json.write(replay);
        Object details = usage.get("output_tokens_details");
        usage(usage, null, details == null ? null : num(map(details).get("thinking_tokens")),
                num(usage.get("cache_read_input_tokens")), num(usage.get("cache_creation_input_tokens")));
        stopped = true;
    }
}
