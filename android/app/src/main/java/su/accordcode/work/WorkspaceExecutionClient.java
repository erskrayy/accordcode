package su.accordcode.work;

import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.atomic.AtomicBoolean;
import org.json.*;

/** Tools-only connection to one already-authorized workspace. No provider or chat API in this client. */
final class WorkspaceExecutionClient {
    final String workspaceId;
    private final Endpoint endpoint;
    private final String token;
    private static final Set<String> READS=new HashSet<>(Arrays.asList("read_file","read_files","file_outline","file_stat","list","glob","grep","git_inspect"));
    WorkspaceExecutionClient(String workspaceId,String origin,String token){
        if(workspaceId==null||!workspaceId.matches("[A-Za-z0-9._-]{1,128}"))throw new IllegalArgumentException("Invalid workspace selection.");
        this.workspaceId=workspaceId;this.endpoint=Endpoint.parse(origin);ApiClient.requireToken(token);this.token=token;
    }
    static final class Capabilities {
        final String workspace;
        final JSONArray schema;
        final Set<String> names;
        Capabilities(String workspace,JSONArray schema,Set<String> names){this.workspace=workspace;this.schema=schema;this.names=Collections.unmodifiableSet(names);}
    }
    static final class Prepared {
        final String id,description;final boolean requiresConfirmation;
        Prepared(String id,String description,boolean confirm){this.id=id;this.description=description;requiresConfirmation=confirm;}
    }
    static final class Result {
        final String output,diff;final boolean error;
        Result(String output,String diff,boolean error){this.output=output;this.diff=diff;this.error=error;}
    }
    Capabilities capabilities(PhoneChatClient.Cancellation cancel)throws Exception {
        JSONObject response=request("GET","/execution/capabilities",null,cancel,20000);
        if(!strictBool(response,"available"))throw new IOException("Attached workspace tools are unavailable. Choose text-only explicitly or reconnect the workspace.");
        String workspace=response.optString("workspace","");if(workspace.isEmpty()||workspace.length()>4096)throw new IOException("Invalid workspace capability response.");
        JSONArray listed=response.optJSONArray("tools");if(listed==null||listed.length()==0||listed.length()>64)throw new IOException("No supported workspace tools are available.");
        JSONArray schema=new JSONArray();Set<String> names=new LinkedHashSet<>();
        for(int i=0;i<listed.length();i++){
            JSONObject row=listed.getJSONObject(i);String name=row.getString("name"),description=row.getString("description");JSONObject input=row.optJSONObject("input_schema");
            // Authentication material is never included in an advertised schema.
            if(!name.matches("[A-Za-z0-9_-]{1,64}")||!names.add(name)||description.length()>4096||input==null||!"object".equals(input.optString("type"))||containsToken(row))throw new IOException("Invalid workspace tool schema.");
            if(input.toString().getBytes(StandardCharsets.UTF_8).length>32*1024)throw new IOException("Workspace tool schema is too large.");
            schema.put(new JSONObject().put("type","function").put("function",new JSONObject().put("name",name).put("description",description).put("parameters",input)));
        }
        if(schema.toString().getBytes(StandardCharsets.UTF_8).length>96*1024)throw new IOException("Workspace tool catalog exceeds its bound.");
        return new Capabilities(redact(workspace),schema,names);
    }
    Prepared prepare(Capabilities capabilities,String name,JSONObject input,PhoneChatClient.Cancellation cancel)throws Exception {
        if(capabilities==null||!capabilities.names.contains(name)||input==null||containsToken(input))throw new IOException("Workspace tool request is not authorized by the attached catalog.");
        if(input.toString().getBytes(StandardCharsets.UTF_8).length>16*1024)throw new IOException("Workspace tool input is too large.");
        JSONObject response=request("POST","/execution/prepare",new JSONObject().put("name",name).put("input",input),cancel,30000);
        String id=response.getString("operation_id");validId(id);
        String description=response.getString("description");
        if(description.trim().isEmpty()||description.length()>24000||containsToken(description)){cancel(id);throw new IOException("Workspace approval preview is invalid or too large.");}
        boolean confirmation;try{confirmation=strictBool(response,"requires_confirmation")||!READS.contains(name);}catch(Exception e){cancel(id);throw e;}
        return new Prepared(id,description,confirmation);
    }
    Result run(Prepared operation,PhoneChatClient.Cancellation cancel)throws Exception {
        validId(operation.id);
        JSONObject response=request("POST","/execution/"+operation.id+"/run",new JSONObject().put("approve",true),cancel,125000);
        String output=response.getString("output"),diff=response.optString("diff","");
        return new Result(redact(output),redact(diff),strictBool(response,"is_error"));
    }
    void cancel(String id){try{validId(id);request("POST","/execution/"+id+"/cancel",new JSONObject(),new PhoneChatClient.Cancellation(),5000);}catch(Exception ignored){}}
    private static void validId(String id)throws IOException {if(id==null||!id.matches("[A-Za-z0-9_-]{1,128}"))throw new IOException("Invalid workspace operation ID.");}
    private static boolean strictBool(JSONObject o,String key)throws Exception {Object v=o.get(key);if(!(v instanceof Boolean))throw new IOException("Invalid workspace operation response.");return(Boolean)v;}
    boolean containsToken(Object value){if(value instanceof String)return ((String)value).contains(token);if(value instanceof JSONObject){JSONObject o=(JSONObject)value;Iterator<String> names=o.keys();while(names.hasNext()){String name=names.next();if(containsToken(name)||containsToken(o.opt(name)))return true;}}else if(value instanceof JSONArray){JSONArray a=(JSONArray)value;for(int i=0;i<a.length();i++)if(containsToken(a.opt(i)))return true;}return false;}
    String redact(String text){return text.replace(token,"███");}
    private JSONObject request(String method,String path,JSONObject body,PhoneChatClient.Cancellation cancel,int timeout)throws Exception {
        String location=endpoint.origin+"/api/v1"+path;if(!endpoint.contains(location)||!path.startsWith("/execution/"))throw new IOException("Invalid workspace route.");
        cancel.requireActive();HttpURLConnection connection=(HttpURLConnection)new URL(location).openConnection(Proxy.NO_PROXY);cancel.attach(connection);
        AtomicBoolean expired=new AtomicBoolean();Timer timer=new Timer("Workspace-tool-deadline",true);timer.schedule(new TimerTask(){public void run(){expired.set(true);connection.disconnect();}},timeout);
        try{
            connection.setInstanceFollowRedirects(false);connection.setConnectTimeout(Math.min(10000,timeout));connection.setReadTimeout(timeout);connection.setUseCaches(false);connection.setRequestMethod(method);connection.setRequestProperty("Authorization","Bearer "+token);connection.setRequestProperty("Accept","application/json");
            if(body!=null){byte[] bytes=body.toString().getBytes(StandardCharsets.UTF_8);if(bytes.length>24*1024)throw new IOException("Workspace tool request bound exceeded.");connection.setDoOutput(true);connection.setRequestProperty("Content-Type","application/json; charset=utf-8");connection.setFixedLengthStreamingMode(bytes.length);try(OutputStream out=connection.getOutputStream()){out.write(bytes);}}
            cancel.requireActive();int code=connection.getResponseCode();if(code<200||code>=300)throw new IOException("Workspace rejected or could not complete the exact operation (HTTP "+code+"). No retry was sent.");
            try(InputStream in=connection.getInputStream()){ByteArrayOutputStream out=new ByteArrayOutputStream();byte[] buffer=new byte[4096];for(int n;(n=in.read(buffer))!=-1;){cancel.requireActive();if(expired.get()||out.size()+n>256*1024)throw new IOException("Workspace response exceeded its limit.");out.write(buffer,0,n);}return new JSONObject(new String(out.toByteArray(),StandardCharsets.UTF_8));}
        }catch(Exception e){if(cancel.isCancelled())throw new IOException("Workspace operation stopped; completion may be unknown.");if(expired.get()||e instanceof SocketTimeoutException)throw new IOException("Workspace operation timed out; completion may be unknown. No retry was sent.");if(e instanceof IOException&&e.getMessage()!=null&&e.getMessage().startsWith("Workspace "))throw e;throw new IOException("Attached workspace is unavailable or returned an invalid response. No retry was sent.");}
        finally{timer.cancel();cancel.detach(connection);connection.disconnect();}
    }
}
