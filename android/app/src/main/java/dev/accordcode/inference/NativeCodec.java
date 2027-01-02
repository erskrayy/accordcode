package dev.accordcode.inference;
import java.util.*;
import org.json.*;
import dev.accordcode.inference.Model.*;

/** One-request codec only. PhoneChatClient owns HTTPS, persistence, approval and cancellation. */
public final class NativeCodec {
    public interface Sink {void text(String text)throws Exception;}
    public static final class Result {
        public final List<ToolCall> calls;public final String replay;public final Usage usage;public final Status status;
        Result(Adapter.Reply r){calls=Collections.unmodifiableList(r.calls);replay=r.replayJson;usage=r.usage;status=r.status;}
    }
    private final Adapter adapter;private final String scope="this-turn";
    private final boolean anthropic;
    private static final class SinkFailure extends RuntimeException {SinkFailure(Exception e){super(e);}}
    public NativeCodec(String protocol,String key,Sink sink){
        anthropic="anthropic_messages".equals(protocol);
        Listener listener=new Listener(){public void onText(String d){try{sink.text(d);}catch(Exception e){throw new SinkFailure(e);}}public void onReasoning(String d){}public void onUsage(Usage u){}};
        adapter=anthropic?new AnthropicAdapter(new Guard(key),listener):new OpenAiAdapter(new Guard(key),listener);
    }
    @SuppressWarnings("unchecked")
    public JSONObject body(String model,JSONArray history,JSONArray schemas)throws Exception {
        List<Message> messages=new ArrayList<>();String system=null;
        for(int i=0;i<history.length();i++){
            JSONObject row=history.getJSONObject(i);String role=row.getString("role"), text=row.optString("content","");
            if("system".equals(role)){system=text;continue;}
            if("tool".equals(role)){messages.add(new Message(Role.TOOL,text,row.getString("tool_call_id"),text.startsWith("Workspace tool reported an error")||text.startsWith("User declined"),null,null,null));continue;}
            List<ToolCall> calls=new ArrayList<>();JSONArray a=row.optJSONArray("tool_calls");if(a!=null)for(int j=0;j<a.length();j++){JSONObject c=a.getJSONObject(j),f=c.getJSONObject("function");calls.add(new ToolCall(c.getString("id"),f.getString("name"),f.getString("arguments")));}
            String replay=row.optString("native_replay",null);
            messages.add(new Message("assistant".equals(role)?Role.ASSISTANT:Role.USER,text,null,false,calls,replay,replay==null?null:scope));
        }
        List<ToolSpec> tools=new ArrayList<>();if(schemas!=null)for(int i=0;i<schemas.length();i++){JSONObject f=schemas.getJSONObject(i).getJSONObject("function");tools.add(new ToolSpec(f.getString("name"),f.getString("description"),(Map<String,Object>)Json.parse(f.getJSONObject("parameters").toString())));}
        return new JSONObject(Json.write(adapter.body(new Request("local",model,system,null,4096,tools),messages,scope)));
    }
    public boolean chunk(String data)throws Exception{try{return adapter.data(data);}catch(SinkFailure e){throw (Exception)e.getCause();}}
    public Result result()throws Exception{try{return new Result(adapter.finish());}catch(SinkFailure e){throw (Exception)e.getCause();}}
}
