package dev.accordcode.inference;

import dev.accordcode.inference.InferenceException.Kind;
import dev.accordcode.inference.Model.*;
import java.util.*;
import static dev.accordcode.inference.Json.obj;

/** Stateless Responses usage: store=false, full history replayed, no server-side conversation. */
final class OpenAiAdapter extends Adapter {
    private final TreeMap<Long, Map<String, Object>> items = new TreeMap<>(); // finished output items
    private final Map<Long, StringBuilder> args = new HashMap<>();
    private final Set<Long> openCalls = new HashSet<>();
    private final Map<Long,Map<String,Object>> startedCalls=new HashMap<>();
    private boolean terminal, refused;

    OpenAiAdapter(Guard g, Listener l) { super(g, l); }
    String path() { return "/v1/responses"; }
    boolean done() { return terminal; }

    Map<String, Object> body(Request r, List<Message> history, String scope) {
        List<Object> input = new ArrayList<>();
        for (Message m : history) {
            if (m.role == Role.TOOL) {
                input.add(obj("type", "function_call_output", "call_id", m.toolCallId,
                        "output", m.toolError ? "ERROR: " + m.text : m.text));
            } else if (m.replayJson != null && scope.equals(m.replayScope)) {
                input.addAll((List<?>) Json.parse(m.replayJson));
            } else {
                if (!m.text.isEmpty())
                    input.add(obj("role", m.role == Role.USER ? "user" : "assistant", "content", m.text));
                for (ToolCall c : m.toolCalls)
                    input.add(obj("type", "function_call", "call_id", c.callId, "name", c.name,
                            "arguments", c.argumentsJson));
            }
        }
        Map<String, Object> b = obj("model", r.model, "input", input, "stream", true, "store", false,
                "include", Collections.singletonList("reasoning.encrypted_content"),
                "max_output_tokens", r.maxOutputTokens);
        if (r.system != null) b.put("instructions", r.system);
        if (r.reasoningEffort != null) b.put("reasoning", obj("effort", r.reasoningEffort));
        if (!r.tools.isEmpty()) {
            List<Object> tools = new ArrayList<>();
            for (ToolSpec t : r.tools)
                tools.add(obj("type", "function", "name", t.name, "description", t.description,
                        "parameters", t.schema, "strict", false));
            b.put("tools", tools);
        }
        return b;
    }

    private long index(Map<String, Object> e) {
        Long i = num(e.get("output_index"));
        if (i == null || i < 0) throw malformed();
        return i;
    }

    void event(String type, Map<String, Object> e) {
        switch (type) {
            case "response.output_text.delta": emitText(str(e, "delta")); break;
            case "response.refusal.delta": refused = true; emitText(str(e, "delta")); break;
            case "response.reasoning_summary_text.delta":
            case "response.reasoning_text.delta": emitReasoning(str(e, "delta")); break;
            case "response.output_item.added": {
                Map<String, Object> item = map(e.get("item"));
                if ("function_call".equals(item.get("type"))) {
                    long i = index(e);
                    if (args.containsKey(i)) throw malformed();
                    Object a = item.get("arguments");
                    startedCalls.put(i,item);args.put(i, new StringBuilder(a instanceof String ? (String) a : ""));
                    openCalls.add(i);
                }
                break;
            }
            case "response.function_call_arguments.delta": {
                long i = index(e);
                if (!openCalls.contains(i)) throw malformed();
                args.get(i).append(str(e, "delta"));
                guard.check(args.get(i).toString());
                break;
            }
            case "response.function_call_arguments.done": {
                long i = index(e);
                if (!openCalls.contains(i) || !args.get(i).toString().equals(str(e, "arguments"))) throw malformed();
                break;
            }
            case "response.output_item.done": {
                long i = index(e);
                Map<String, Object> item = map(e.get("item"));
                if (items.put(i, item) != null) throw malformed();
                if ("function_call".equals(item.get("type"))) {
                    if (!openCalls.remove(i) || !args.get(i).toString().equals(str(item, "arguments"))) throw malformed();
                    Map<String,Object> started=startedCalls.get(i);
                    for(String k:Arrays.asList("id","call_id","name"))if(!Objects.equals(started.get(k),item.get(k)))throw malformed();
                } else if (openCalls.contains(i)) throw malformed();
                break;
            }
            case "error": throw failure(e);
            case "response.failed": {
                Map<String, Object> r = map(e.get("response"));
                throw failure(r.get("error") == null ? e : map(r.get("error")));
            }
            case "response.completed": complete(map(e.get("response")), false); break;
            case "response.incomplete": complete(map(e.get("response")), true); break;
            default: break;
        }
    }
    private InferenceException failure(Map<String, Object> m) {
        String code = guard.token(m.get("code"));
        Kind k = "rate_limit_exceeded".equals(code) ? Kind.RATE_LIMITED : Kind.PROVIDER_ERROR;
        return new InferenceException(k, 0, code, requestId, null);
    }

    private void complete(Map<String, Object> r, boolean incomplete) {
        model = guard.token(r.get("model"));
        responseId = guard.token(r.get("id"));
        if (incomplete) {
            Object d = r.get("incomplete_details");
            String why = d == null ? null : guard.token(map(d).get("reason"));
            reply.status = "content_filter".equals(why) ? Status.REFUSED : Status.OUTPUT_LIMIT;
            reply.detail = why;
        } else {
            if (!openCalls.isEmpty() || !"completed".equals(r.get("status")) || !(r.get("output") instanceof List)) throw malformed();
            List<?> finalItems=(List<?>)r.get("output");
            if(finalItems.size()!=items.size())throw malformed();
            for(int i=0;i<finalItems.size();i++)if(!Objects.equals(finalItems.get(i),items.get((long)i)))throw malformed();
        }

        for (Map<String, Object> item : items.values()) {
            Object t = item.get("type");
            if ("message".equals(t)) {
                Object content = item.get("content");
                if (!(content instanceof List)) throw malformed();
                for (Object part : (List<?>) content)
                    if ("refusal".equals(map(part).get("type"))) refused = true;
            } else if (!"reasoning".equals(t) && !"function_call".equals(t))
                throw new InferenceException(Kind.UNSUPPORTED);
        }
        if (refused) reply.status = Status.REFUSED;
        if (reply.status == null) {
            for (Map<String, Object> item : items.values())
                if ("function_call".equals(item.get("type")))
                    call(str(item, "call_id"), str(item, "name"), str(item, "arguments"));
            if (reply.calls.isEmpty()) reply.status = Status.COMPLETED;
        }
        List<Object> replay = new ArrayList<Object>(items.values());
        guard.check(replay);
        reply.replayJson = Json.write(replay);
        if (r.get("usage") != null) {
            Map<String, Object> u = map(r.get("usage"));
            Object od = u.get("output_tokens_details"), id = u.get("input_tokens_details");
            usage(u, num(u.get("total_tokens")), od == null ? null : num(map(od).get("reasoning_tokens")),
                    id == null ? null : num(map(id).get("cached_tokens")), null);
        }
        terminal = true;
    }
}
