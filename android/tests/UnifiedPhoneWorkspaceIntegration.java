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
import javax.net.ssl.*;
import org.json.*;

/** Native Android phone transport + real Rust execution endpoint + local mock TLS model. */
public final class UnifiedPhoneWorkspaceIntegration {
    private static final String KEY="unified-phone-provider-fixture-secret", BASE="https://phone-provider.example/v1";
    static int checks;
    static void check(boolean ok,String label){if(!ok)throw new AssertionError(label);System.out.println("ok "+(++checks)+" "+label);}
    static String answer(String text)throws Exception{
        return new JSONObject().put("choices",new JSONArray().put(new JSONObject().put("message",new JSONObject().put("role","assistant").put("content",text)).put("finish_reason","stop"))).toString();
    }
    static String tools(String id,String name,JSONObject args)throws Exception{
        JSONObject call=new JSONObject().put("id",id).put("type","function").put("function",new JSONObject().put("name",name).put("arguments",args.toString()));
        return new JSONObject().put("choices",new JSONArray().put(new JSONObject().put("message",new JSONObject().put("role","assistant").put("content",JSONObject.NULL).put("tool_calls",new JSONArray().put(call))).put("finish_reason","tool_calls"))).toString();
    }
    public static void main(String[] args)throws Exception{
        Path root=Paths.get(args[0]),storage=Paths.get(args[1]);
        String origin=args[2],token=Files.readString(Paths.get(args[3])).trim();
        KeyStore ks=KeyStore.getInstance("PKCS12");char[] pass="fixture-pass".toCharArray();
        try(InputStream in=Files.newInputStream(Paths.get(args[4]))){ks.load(in,pass);}
        KeyManagerFactory km=KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());km.init(ks,pass);
        TrustManagerFactory tm=TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());tm.init(ks);
        SSLContext ssl=SSLContext.getInstance("TLS");ssl.init(km.getKeyManagers(),tm.getTrustManagers(),null);
        HttpsServer model=HttpsServer.create(new InetSocketAddress(InetAddress.getLoopbackAddress(),0),0);
        ExecutorService pool=Executors.newCachedThreadPool();model.setExecutor(pool);model.setHttpsConfigurator(new HttpsConfigurator(ssl));
        List<JSONObject> requests=Collections.synchronizedList(new ArrayList<>());
        List<String> auth=Collections.synchronizedList(new ArrayList<>());
        BlockingQueue<String> responses=new LinkedBlockingQueue<>();
        model.createContext("/v1/chat/completions",ex->{try{
            auth.add(ex.getRequestHeaders().getFirst("Authorization"));
            requests.add(new JSONObject(new String(ex.getRequestBody().readAllBytes(),StandardCharsets.UTF_8)));
            String response=responses.poll(10,TimeUnit.SECONDS);if(response==null)throw new IOException("fixture queue empty");
            byte[] data=response.getBytes(StandardCharsets.UTF_8);ex.getResponseHeaders().set("Content-Type","application/json");
            ex.sendResponseHeaders(200,data.length);try(OutputStream out=ex.getResponseBody()){out.write(data);}
        }catch(Exception e){ex.close();}});
        model.start();
        try{
            PhoneChatClient.ConnectionFactory factory=url->{
                if(!url.toString().equals(BASE+"/chat/completions"))throw new IOException("unexpected model URL");
                HttpsURLConnection c=(HttpsURLConnection)new URL("https://localhost:"+model.getAddress().getPort()+"/v1/chat/completions").openConnection(Proxy.NO_PROXY);
                c.setSSLSocketFactory(ssl.getSocketFactory());return c;
            };
            KeyGenerator gen=KeyGenerator.getInstance("AES");gen.init(256);
            PhoneChatRepository phone=new PhoneChatRepository(storage.resolve("phone.bin").toFile(),gen.generateKey());
            PhoneChatRepository.Profile profile=phone.createProfile("Unified fixture",BASE,"model-one",KEY);
            PhoneChatRepository.Chat chat=phone.createChat(profile.id);String id=chat.id;
            List<String> approvals=new ArrayList<>(),status=new ArrayList<>();
            PhoneChatClient.Listener listener=new PhoneChatClient.Listener(){
                public void onDelta(String text){}
                public void onTool(PhoneChatStore.ToolActivity tool){status.add(tool.name+":"+tool.status);}
                public boolean approveTool(String name,String description,PhoneChatClient.Cancellation cancellation){
                    if(!description.contains(root.toString()))throw new AssertionError("approval lacked exact workspace");
                    approvals.add(name);
                    return !"delete_file".equals(name);
                }
            };
            responses.add(answer("plain response"));
            chat=PhoneChatClient.sendInternal(phone,id,"before attach",null,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(chat.messages.size()==2&&!requests.get(0).has("tools"),"single conversation usable without workspace");
            WorkspaceExecutionClient workspace=new WorkspaceExecutionClient("fixture",origin,token);
            chat=phone.attachWorkspace(id,"fixture");
            check(chat.id.equals(id)&&chat.messages.size()==2&&chat.profileId.equals(profile.id),"attach keeps identity and provider/history");
            responses.add(tools("call-1","write_file",new JSONObject().put("path","phone-created.txt").put("content","actual native client write")));
            responses.add(answer("file created"));
            chat=PhoneChatClient.sendInternal(phone,id,"create a file",workspace,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(Files.readString(root.resolve("phone-created.txt")).equals("actual native client write"),"actual Rust workspace file created from phone model call");
            check(approvals.equals(List.of("write_file"))&&status.contains("write_file:done"),"exact mutation approval and tool activity");
            check(requests.get(1).has("tools")&&requests.get(1).toString().contains("before attach"),"same provider sees prior chat and fresh workspace tools");
            check(requests.get(2).toString().contains("call-1")&&requests.get(2).toString().contains("Workspace tool completed"),"real tool result reaches selected model");
            responses.add(tools("call-2","read_file",new JSONObject().put("path","phone-created.txt")));
            responses.add(answer("verified contents"));
            chat=PhoneChatClient.sendInternal(phone,id,"read file",workspace,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(approvals.size()==1&&status.contains("read_file:done"),"read auto-dispatch via real broker without redundant approval");
            check(requests.get(4).toString().contains("actual native client write"),"actual read result reached model");
            responses.add(tools("call-3","delete_file",new JSONObject().put("path","phone-created.txt")));
            responses.add(answer("not deleted"));
            chat=PhoneChatClient.sendInternal(phone,id,"delete file",workspace,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(approvals.equals(List.of("write_file","delete_file"))&&status.contains("delete_file:denied")&&Files.exists(root.resolve("phone-created.txt")),"denied mutation never touches actual disk");
            phone.attachWorkspace(id,"");
            responses.add(answer("ordinary chat again"));
            chat=PhoneChatClient.sendInternal(phone,id,"after detach",null,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(chat.id.equals(id)&&chat.messages.size()==10&&!requests.get(7).has("tools")&&requests.get(7).toString().contains("before attach"),"detach leaves entire conversation in same chat without workspace tools");
            check(phone.profiles().size()==1&&phone.chats().size()==1&&auth.stream().allMatch(s->s.equals("Bearer "+KEY)),"one provider registry and history; no model account switching");
            check(requests.stream().noneMatch(r->r.toString().contains(token)),"workspace credential never sent to model");
            check(rawStorageSafe(storage,KEY),"provider key and prior text not stored in plaintext");
            check(responses.isEmpty(),"no unexpected retries or extra model calls");
            System.out.println("UNIFIED_ANDROID_REAL_BROKER_OK "+checks);
        }finally{model.stop(0);pool.shutdownNow();}
    }
    static boolean rawStorageSafe(Path storage,String key)throws Exception{
        byte[] raw=Files.readAllBytes(storage.resolve("phone.bin"));String ascii=new String(raw,StandardCharsets.ISO_8859_1);
        return !ascii.contains(key)&&!ascii.contains("before attach");
    }
}
