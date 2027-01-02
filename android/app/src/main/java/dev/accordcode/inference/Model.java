package dev.accordcode.inference;

import java.util.*;

/** Engine-facing types and ports. AccordCode binds its own registry, store and broker to these. */
public final class Model {
    private Model() {}

    public enum Protocol { ANTHROPIC_MESSAGES, OPENAI_RESPONSES }
    public enum Role { USER, ASSISTANT, TOOL }
    public enum Status { COMPLETED, REFUSED, OUTPUT_LIMIT, PAUSED }

    /** baseUrl is https and excludes "/v1". */
    public static final class Provider {
        public final String id, baseUrl; public final Protocol protocol;
        public Provider(String id, Protocol protocol, String baseUrl) {
            this.id = id; this.protocol = protocol; this.baseUrl = baseUrl;
        }
    }
    /** View of the single encrypted registry. The key is read per request and never stored here. */
    public interface ProviderRegistry { Provider provider(String id); String apiKey(String id); }

    public static final class ToolSpec {
        public final String name, description; public final Map<String, Object> schema;
        public ToolSpec(String name, String description, Map<String, Object> schema) {
            this.name = name; this.description = description; this.schema = schema;
        }
    }
    /** The only data that crosses into the workspace. */
    public static final class ToolCall {
        public final String callId, name, argumentsJson;
        public ToolCall(String callId, String name, String argumentsJson) {
            this.callId = callId; this.name = name; this.argumentsJson = argumentsJson;
        }
    }
    public static final class ToolResult {
        public final String output; public final boolean error;
        public ToolResult(String output, boolean error) { this.output = output; this.error = error; }
    }
    /** AccordCode's broker: owns approval, local/remote routing and execution. Should honour cancel. */
    public interface ToolBroker { ToolResult execute(ToolCall call, CancelToken cancel) throws Exception; }

    public static final class Message {
        public final Role role;
        public final String text, toolCallId;
        public final boolean toolError;
        public final List<ToolCall> toolCalls;
        /** Provider-native output (signed thinking, encrypted reasoning). Persist it with the message. */
        public final String replayJson, replayScope;
        public Message(Role role, String text, String toolCallId, boolean toolError,
                       List<ToolCall> toolCalls, String replayJson, String replayScope) {
            this.role = role; this.text = text; this.toolCallId = toolCallId; this.toolError = toolError;
            this.toolCalls = toolCalls == null ? Collections.<ToolCall>emptyList()
                    : Collections.unmodifiableList(new ArrayList<>(toolCalls));
            this.replayJson = replayJson; this.replayScope = replayScope;
        }
        public static Message user(String text) { return new Message(Role.USER, text, null, false, null, null, null); }
    }
    /** The phone-owned conversation. append must be durable before returning. */
    public interface Conversation { String id(); List<Message> messages(); void append(Message m); }

    /** Counts exactly as reported; null means the provider did not report the field. Never summed. */
    public static final class Usage {
        public final Long input, output, total, reasoning, cacheRead, cacheWrite;
        public final String rawJson, model, responseId, requestId;
        Usage(Long input, Long output, Long total, Long reasoning, Long cacheRead, Long cacheWrite,
              String rawJson, String model, String responseId, String requestId) {
            this.input = input; this.output = output; this.total = total; this.reasoning = reasoning;
            this.cacheRead = cacheRead; this.cacheWrite = cacheWrite; this.rawJson = rawJson;
            this.model = model; this.responseId = responseId; this.requestId = requestId;
        }
    }
    public static final class Request {
        public final String providerId, model, system, reasoningEffort; // effort may be null
        public final int maxOutputTokens;
        public final List<ToolSpec> tools;
        public Request(String providerId, String model, String system, String reasoningEffort,
                       int maxOutputTokens, List<ToolSpec> tools) {
            this.providerId = providerId; this.model = model; this.system = system;
            this.reasoningEffort = reasoningEffort; this.maxOutputTokens = maxOutputTokens; this.tools = tools;
        }
    }
    /** Deltas are provisional until run() returns. */
    public interface Listener {
        void onText(String delta);
        void onReasoning(String delta);
        void onUsage(Usage usage);
    }
    public static final class Outcome {
        public final Status status; public final String text, detail; public final List<Usage> usage;
        Outcome(Status status, String text, String detail, List<Usage> usage) {
            this.status = status; this.text = text; this.detail = detail; this.usage = usage;
        }
    }
}
