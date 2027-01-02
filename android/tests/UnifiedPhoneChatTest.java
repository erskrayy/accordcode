package su.accordcode.work;

import com.sun.net.httpserver.*;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.KeyStore;
import java.util.*;
import java.util.concurrent.*;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.Cipher;
import javax.crypto.spec.GCMParameterSpec;
import javax.net.ssl.*;
import org.json.*;

/** Actual TLS provider and local, authorized tools-only broker mocks; no external requests. */
public final class UnifiedPhoneChatTest {
    static final String KEY="fixture-provider-key-123456",TOKEN="fixture-workspace-bearer-987654",BASE="https://provider.example/v1",WS="embedded-linux";
    static int n;
    static void check(boolean ok,String label){if(!ok)throw new AssertionError(label);System.out.println("ok "+(++n)+" "+label);}
    interface Action{void run()throws Exception;}
    static void fails(Action a,String label)throws Exception{try{a.run();throw new AssertionError(label+" accepted");}catch(IOException|IllegalArgumentException ex){check(!ex.getMessage().contains(KEY)&&!ex.getMessage().contains(TOKEN),label);}}
    static String event(JSONObject delta,Object finish)throws Exception{return "data: "+new JSONObject().put("choices",new JSONArray().put(new JSONObject().put("delta",delta).put("finish_reason",finish))).toString()+"\n\n";}
    static String text(String value)throws Exception{return event(new JSONObject().put("content",value),JSONObject.NULL)+event(new JSONObject(),"stop")+"data: [DONE]\n\n";}
    static JSONObject part(int index,String id,String name,String args)throws Exception {JSONObject f=new JSONObject();if(name!=null)f.put("name",name);if(args!=null)f.put("arguments",args);JSONObject call=new JSONObject().put("index",index).put("function",f);if(id!=null)call.put("id",id).put("type","function");return call;}
    static String fragment(JSONObject... parts)throws Exception {JSONArray a=new JSONArray();for(JSONObject p:parts)a.put(p);return event(new JSONObject().put("tool_calls",a),JSONObject.NULL);}
    static String finishTools()throws Exception{return event(new JSONObject(),"tool_calls")+"data: [DONE]\n\n";}
    static String call(String id,String name,String args)throws Exception{return fragment(part(0,id,name,args))+finishTools();}
    static void reply(HttpExchange e,int status,String type,String body)throws IOException {e.getResponseHeaders().set("Content-Type",type);byte[] b=body.getBytes(StandardCharsets.UTF_8);e.sendResponseHeaders(status,b.length);try(OutputStream out=e.getResponseBody()){out.write(b);}}
    static JSONObject tool(String name)throws Exception{return new JSONObject().put("name",name).put("description","Test tool "+name).put("input_schema",new JSONObject().put("type","object").put("properties",new JSONObject()));}
    static final class Broker {
        final List<String> prepared=new ArrayList<>(),run=new ArrayList<>(),cancel=new ArrayList<>();final List<String> bodies=new ArrayList<>();final Map<String,String> names=new HashMap<>();boolean failPrepare=false;
        synchronized void handle(HttpExchange e)throws IOException{
            try{
                String path=e.getRequestURI().getPath(),auth=e.getRequestHeaders().getFirst("Authorization"),body=new String(e.getRequestBody().readAllBytes(),StandardCharsets.UTF_8);bodies.add(body);
                if(!("Bearer "+TOKEN).equals(auth)){reply(e,401,"application/json","{}");return;}
                if(path.endsWith("/capabilities")){reply(e,200,"application/json",new JSONObject().put("workspace","/fixture/workspace").put("available",true).put("tools",new JSONArray().put(tool("read_file")).put(tool("write_file"))).toString());return;}
                if(path.endsWith("/prepare")){
                    if(failPrepare){reply(e,503,"application/json","{}");return;}
                    JSONObject input=new JSONObject(body);if(!input.keySet().equals(new HashSet<>(Arrays.asList("name","input"))))throw new IOException();
                    String name=input.getString("name"),id="operation-"+(prepared.size()+1);prepared.add(name);names.put(id,name);
                    // Deliberately false even for write: the native client must
                    // independently insist on explicit user confirmation.
                    reply(e,200,"application/json",new JSONObject().put("operation_id",id).put("description","Exact inspected "+name).put("requires_confirmation",false).toString());return;
                }
                String[] parts=path.split("/");String id=parts[parts.length-2];if(!names.containsKey(id)){reply(e,404,"application/json","{}");return;}
                if(path.endsWith("/run")){if(!new JSONObject(body).getBoolean("approve")||run.contains(id)||cancel.contains(id))throw new IOException();run.add(id);reply(e,200,"application/json",new JSONObject().put("output","actual workspace result "+TOKEN).put("is_error",false).put("diff","").put("files_changed",new JSONArray()).toString());return;}
                if(path.endsWith("/cancel")){cancel.add(id);reply(e,200,"application/json","{\"cancelled\":true}");return;}
                reply(e,404,"application/json","{}");
            }catch(Exception ex){reply(e,500,"application/json","{}");}
        }
    }
    public static void main(String[] args)throws Exception {
        Path temp=Files.createTempDirectory("unified-phone-chat-");ExecutorService executor=Executors.newCachedThreadPool();HttpsServer provider=null;HttpServer broker=null;
        try{
            char[] pass="fixture-pass".toCharArray();KeyStore ks=KeyStore.getInstance("PKCS12");try(InputStream in=Files.newInputStream(Paths.get(args[0]))){ks.load(in,pass);}KeyManagerFactory km=KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());km.init(ks,pass);TrustManagerFactory tm=TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());tm.init(ks);SSLContext tls=SSLContext.getInstance("TLS");tls.init(km.getKeyManagers(),tm.getTrustManagers(),null);
            List<JSONObject> requests=Collections.synchronizedList(new ArrayList<>());List<String> providerAuth=Collections.synchronizedList(new ArrayList<>());BlockingQueue<String> responses=new LinkedBlockingQueue<>();
            provider=HttpsServer.create(new InetSocketAddress("127.0.0.1",0),0);provider.setHttpsConfigurator(new HttpsConfigurator(tls));provider.setExecutor(executor);
            provider.createContext("/v1/chat/completions",e->{try{providerAuth.add(e.getRequestHeaders().getFirst("Authorization"));requests.add(new JSONObject(new String(e.getRequestBody().readAllBytes(),StandardCharsets.UTF_8)));String s=responses.poll(5,TimeUnit.SECONDS);reply(e,s==null?500:200,"text/event-stream",s==null?"":s);}catch(Exception ex){e.close();}});
            provider.createContext("/v1/models",e->{try{providerAuth.add(e.getRequestHeaders().getFirst("Authorization"));reply(e,200,"application/json",new JSONObject().put("data",new JSONArray().put(new JSONObject().put("id","model-a")).put(new JSONObject().put("id","model-b")).put(new JSONObject().put("id",KEY))).toString());}catch(Exception ex){e.close();}});provider.start();int port=provider.getAddress().getPort();
            PhoneChatClient.ConnectionFactory factory=url->{if(!url.toString().startsWith(BASE+"/")||!Arrays.asList("/v1/chat/completions","/v1/models").contains(url.getPath()))throw new IOException("unexpected endpoint");HttpsURLConnection c=(HttpsURLConnection)new URL("https://localhost:"+port+url.getPath()).openConnection(Proxy.NO_PROXY);c.setSSLSocketFactory(tls.getSocketFactory());return c;};
            Broker fixture=new Broker();broker=HttpServer.create(new InetSocketAddress("127.0.0.1",0),0);broker.setExecutor(executor);broker.createContext("/api/v1/execution",fixture::handle);broker.start();WorkspaceExecutionClient workspace=new WorkspaceExecutionClient(WS,"http://127.0.0.1:"+broker.getAddress().getPort(),TOKEN);
            KeyGenerator gen=KeyGenerator.getInstance("AES");gen.init(256);SecretKey key=gen.generateKey();File file=temp.resolve("chat.bin").toFile();PhoneChatRepository store=new PhoneChatRepository(file,key);
            PhoneChatRepository.Profile profile=store.createProfile("One provider",BASE,"model-a",KEY);PhoneChatRepository.Chat chat=store.createChat(profile.id);String chatId=chat.id;
            check(chat.model.equals("model-a")&&chat.workspaceId.isEmpty(),"one canonical chat starts detached with exact selected model");
            List<String> models=PhoneChatClient.discoverModelsInternal(BASE,KEY,new PhoneChatClient.Cancellation(),factory);check(models.equals(Arrays.asList("model-a","model-b")),"GET models exact endpoint, key-echo ID filtered");
            check(store.chat(chatId).model.equals("model-a"),"discovery does not silently select model");
            responses.add(text("Initial answer"));PhoneChatClient.sendInternal(store,chatId,"Initial history",new PhoneChatClient.Cancellation(),null,factory);check(!requests.get(0).has("tools")&&fixture.bodies.isEmpty(),"ordinary native chat runs without Debian or broker");
            chat=store.attachWorkspace(chatId,WS);chat=store.selectModel(chatId,profile.id,"model-b");check(chat.id.equals(chatId)&&chat.messages.size()==2&&chat.workspaceId.equals(WS)&&chat.model.equals("model-b"),"attach and exact model change preserve history and identity");
            responses.add(event(new JSONObject().put("content","Inspecting."),JSONObject.NULL)+fragment(part(0,"call_read","read_","{\"path\":"),part(1,"call_write","write_","{\"path\":\"b"))+fragment(part(0,null,"file","\"a.txt\"}"),part(1,null,"file",".txt\",\"content\":\"draft\"}"))+finishTools());
            responses.add(text("Read succeeded; write declined."));List<String> approvals=new ArrayList<>();List<PhoneChatStore.ToolActivity> traces=new ArrayList<>();StringBuilder visible=new StringBuilder();
            PhoneChatClient.Listener deny=new PhoneChatClient.Listener(){public void onDelta(String s){visible.append(s);}public void onTool(PhoneChatStore.ToolActivity a){traces.add(a);}public boolean approveTool(String name,String description,PhoneChatClient.Cancellation c){approvals.add(description);return false;}};
            chat=PhoneChatClient.sendInternal(store,chatId,"Read and edit",workspace,false,new PhoneChatClient.Cancellation(),deny,factory);
            check(requests.get(1).getString("model").equals("model-b")&&requests.get(1).has("tools")&&requests.get(1).getJSONArray("messages").getJSONObject(1).getString("content").equals("Initial history"),"attached provider receives real broker schemas and same prior conversation");
            check(fixture.prepared.equals(Arrays.asList("read_file","write_file"))&&fixture.run.equals(Collections.singletonList("operation-1"))&&fixture.cancel.equals(Collections.singletonList("operation-2")),"streamed split calls assemble, read runs once, declined mutation is cancelled");
            check(approvals.size()==1&&approvals.get(0).contains("write_file")&&approvals.get(0).contains("/fixture/workspace")&&approvals.get(0).contains("b.txt")&&approvals.get(0).contains("draft"),"exact local confirmation required despite broker false flag for mutation");
            JSONArray followup=requests.get(2).getJSONArray("messages");String follow=followup.toString();check(follow.contains("call_read")&&follow.contains("call_write")&&follow.contains("actual workspace result")&&follow.contains("User declined")&&!follow.contains(TOKEN),"same provider turn receives real output and denied result; broker token redacted");
            check(chat.messages.get(chat.messages.size()-1).tools.size()==2&&chat.messages.get(chat.messages.size()-1).tools.get(0).status.equals("done")&&chat.messages.get(chat.messages.size()-1).tools.get(1).status.equals("denied"),"tool activity persisted with honest outcome");
            check(visible.toString().equals("Inspecting.\n\nRead succeeded; write declined."),"one continuous assistant answer across tool rounds");
            check(fixture.bodies.stream().noneMatch(s->s.contains(KEY)||s.contains("Initial history")||s.contains("Initial answer")),"workspace broker receives no provider key or chat history");
            check(providerAuth.stream().allMatch(s->s.equals("Bearer "+KEY)),"provider receives no workspace token in Authorization");
            final int before=fixture.run.size();responses.add(call("call_allow","write_file","{\"path\":\"ok.txt\",\"content\":\"approved\"}"));responses.add(text("Write was approved."));
            PhoneChatClient.Listener allow=new PhoneChatClient.Listener(){public void onDelta(String s){}public boolean approveTool(String name,String description,PhoneChatClient.Cancellation c){return description.contains("ok.txt")&&description.contains("approved");}};PhoneChatClient.sendInternal(store,chatId,"Approve edit",workspace,false,new PhoneChatClient.Cancellation(),allow,factory);check(fixture.run.size()==before+1,"explicit approval executes exact prepared mutation once");
            responses.add(call("call_cancel","write_file","{\"path\":\"cancel.txt\",\"content\":\"x\"}"));PhoneChatClient.Cancellation stop=new PhoneChatClient.Cancellation();int runs=fixture.run.size();fails(()->PhoneChatClient.sendInternal(store,chatId,"Cancel operation",workspace,false,stop,new PhoneChatClient.Listener(){public void onDelta(String s){}public boolean approveTool(String name,String description,PhoneChatClient.Cancellation c){c.cancel();return true;}},factory),"cancellation while awaiting approval");check(fixture.run.size()==runs&&fixture.cancel.size()==2,"cancelled approval never executes prepared operation");
            int sent=requests.size(),oldMessages=store.chat(chatId).messages.size();fails(()->PhoneChatClient.sendInternal(store,chatId,"Not silently rerouted",null,false,new PhoneChatClient.Cancellation(),null,factory),"unavailable attached workspace requires explicit choice");check(requests.size()==sent&&store.chat(chatId).messages.size()==oldMessages,"no hidden fallback or durable submission");
            responses.add(text("Explicit text-only"));PhoneChatClient.sendInternal(store,chatId,"Use text-only this time",null,true,new PhoneChatClient.Cancellation(),null,factory);check(!requests.get(requests.size()-1).has("tools")&&store.chat(chatId).workspaceId.equals(WS),"explicit temporary text-only leaves attachment intact for next turn");
            int prepared=fixture.prepared.size();responses.add(call("call_secret","read_file",new JSONObject().put("path",KEY).toString()));fails(()->PhoneChatClient.sendInternal(store,chatId,"Unsafe generated args",workspace,false,new PhoneChatClient.Cancellation(),null,factory),"provider-key argument refused");check(fixture.prepared.size()==prepared,"provider key never forwarded to workspace");
            responses.add(call("call_token","read_file",new JSONObject().put("path",TOKEN).toString()));fails(()->PhoneChatClient.sendInternal(store,chatId,"Unsafe workspace token",workspace,false,new PhoneChatClient.Cancellation(),null,factory),"workspace-token argument refused");check(fixture.prepared.size()==prepared,"workspace token not copied into tool input");
            responses.add(fragment(part(0,"call_bad","read_file","{\"path\":"))+finishTools());fails(()->PhoneChatClient.sendInternal(store,chatId,"Incomplete call",workspace,false,new PhoneChatClient.Cancellation(),null,factory),"incomplete tool JSON refused");check(fixture.prepared.size()==prepared,"no incomplete call execution");
            fixture.failPrepare=true;responses.add(call("call_unavailable","read_file","{\"path\":\"a.txt\"}"));int beforeFailure=requests.size();fails(()->PhoneChatClient.sendInternal(store,chatId,"Workspace disappears",workspace,false,new PhoneChatClient.Cancellation(),null,factory),"workspace failure after provider request is honest");check(requests.size()==beforeFailure+1,"no repeated provider round or alternate workspace after broker failure");
            PhoneChatRepository reopened=new PhoneChatRepository(file,key);PhoneChatRepository.Chat restored=reopened.chat(chatId);check(restored.workspaceId.equals(WS)&&restored.model.equals("model-b")&&restored.messages.size()==store.chat(chatId).messages.size(),"canonical encrypted history, model and workspace survive restart");
            check(restored.messages.stream().anyMatch(m->!m.tools.isEmpty()),"retained tool history after reopen");
            reopened.attachWorkspace(chatId,null);check(reopened.chat(chatId).workspaceId.isEmpty()&&reopened.chat(chatId).messages.size()==restored.messages.size(),"detach preserves history");
            // Legacy encrypted v1 records had no model/workspace fields. Open
            // them rather than wiping or copying data into the guest.
            String legacyId=UUID.randomUUID().toString(),legacyProfile=UUID.randomUUID().toString();File legacy=temp.resolve("legacy.bin").toFile();JSONObject lp=new JSONObject().put("id",legacyProfile).put("name","Legacy").put("baseUrl",BASE).put("model","legacy-model").put("apiKey",KEY);JSONObject lc=new JSONObject().put("id",legacyId).put("profileId",legacyProfile).put("title","Old chat").put("updatedAt",1).put("draft","old draft").put("messages",new JSONArray().put(new JSONObject().put("role","user").put("text","old prompt").put("status","complete")).put(new JSONObject().put("role","assistant").put("text","old answer").put("status","complete")));
            byte[] magic="ACCORD-PHONE-CHAT-1".getBytes(StandardCharsets.US_ASCII);Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");cipher.init(Cipher.ENCRYPT_MODE,key);cipher.updateAAD(magic);byte[] encrypted=cipher.doFinal(new JSONObject().put("version",1).put("profiles",new JSONArray().put(lp)).put("chats",new JSONArray().put(lc)).toString().getBytes(StandardCharsets.UTF_8));try(OutputStream os=new FileOutputStream(legacy)){os.write(magic);os.write(cipher.getIV());os.write(encrypted);}PhoneChatRepository migrated=new PhoneChatRepository(legacy,key);PhoneChatRepository.Chat old=migrated.chat(legacyId);check(old.model.equals("legacy-model")&&old.workspaceId.isEmpty()&&old.messages.size()==2&&migrated.draft(legacyId).equals("old draft"),"legacy encrypted phone chat migration preserves data");
            System.out.println(n+" unified phone chat checks passed");
        }finally{if(provider!=null)provider.stop(0);if(broker!=null)broker.stop(0);executor.shutdownNow();try(java.util.stream.Stream<Path> paths=Files.walk(temp)){paths.sorted(Comparator.reverseOrder()).forEach(path->{try{Files.delete(path);}catch(IOException ignored){}});}}
    }
}
