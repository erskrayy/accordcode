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

/** Real phone loop and paired Rust broker, two provider protocol fixtures over local TLS. */
public final class NativeProtocolRealWorkspaceIntegration {
    private static final String AKEY="anthropic-fixture-secret-abc", RKEY="responses-fixture-secret-def";
    private static int n;
    static JSONObject o(Object... pairs)throws Exception{JSONObject v=new JSONObject();for(int i=0;i<pairs.length;i+=2)v.put((String)pairs[i],pairs[i+1]);return v;}
    static JSONArray a(Object... values){JSONArray v=new JSONArray();for(Object value:values)v.put(value);return v;}
    static String s(JSONObject... events){StringBuilder b=new StringBuilder();for(JSONObject e:events)b.append("data: ").append(e).append("\n\n");return b.toString();}
    static void check(boolean yes,String label){if(!yes)throw new AssertionError(label);System.out.println("ok "+(++n)+" "+label);}
    static JSONObject amsg(String id,String model)throws Exception{return o("type","message_start","message",o("id",id,"model",model,"usage",o("input_tokens",12,"output_tokens",0)));}
    static String anthropicTool()throws Exception{
        return s(amsg("msg_a1","claude-fixture"),
            o("type","content_block_start","index",0,"content_block",o("type","tool_use","id","toolu_a","name","write_file","input",o())),
            o("type","content_block_delta","index",0,"delta",o("type","input_json_delta","partial_json","{\"path\":\"from-anthropic.txt\",\"content\":\"native anthropic write\"}")),
            o("type","content_block_stop","index",0),o("type","message_delta","delta",o("stop_reason","tool_use"),"usage",o("output_tokens",4)),o("type","message_stop"));
    }
    static String anthropicText()throws Exception{
        return s(amsg("msg_a2","claude-fixture"),
            o("type","content_block_start","index",0,"content_block",o("type","text","text","")),
            o("type","content_block_delta","index",0,"delta",o("type","text_delta","text","Anthropic wrote the file.")),
            o("type","content_block_stop","index",0),o("type","message_delta","delta",o("stop_reason","end_turn"),"usage",o("output_tokens",6)),o("type","message_stop"));
    }
    static String responsesTool()throws Exception{
        String args="{\"path\":\"from-responses.txt\",\"content\":\"native responses write\"}";
        JSONObject item=o("id","fc_1","type","function_call","call_id","call_r","name","write_file","arguments",args);
        return s(o("type","response.output_item.added","output_index",0,"item",o("id","fc_1","type","function_call","call_id","call_r","name","write_file","arguments","")),
            o("type","response.function_call_arguments.delta","output_index",0,"delta",args),
            o("type","response.function_call_arguments.done","output_index",0,"arguments",args),
            o("type","response.output_item.done","output_index",0,"item",item),
            o("type","response.completed","response",o("id","resp_r1","model","responses-fixture","status","completed","output",a(item),"usage",o("input_tokens",21,"output_tokens",7,"total_tokens",28))));
    }
    static String responsesText()throws Exception{
        String text="Responses wrote the file.";JSONObject item=o("type","message","id","msg_r","role","assistant","content",a(o("type","output_text","text",text)));
        return s(o("type","response.output_text.delta","output_index",0,"content_index",0,"delta",text),
            o("type","response.output_item.done","output_index",0,"item",item),
            o("type","response.completed","response",o("id","resp_r2","model","responses-fixture","status","completed","output",a(item),"usage",o("input_tokens",30,"output_tokens",8,"total_tokens",38))));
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
        HttpHandler handler=ex->{try{
            boolean isA=ex.getRequestURI().getPath().endsWith("/messages");
            auth.add(isA?ex.getRequestHeaders().getFirst("x-api-key"):ex.getRequestHeaders().getFirst("Authorization"));
            requests.add(new JSONObject(new String(ex.getRequestBody().readAllBytes(),StandardCharsets.UTF_8)));
            String response=responses.poll(10,TimeUnit.SECONDS);if(response==null)throw new IOException();
            byte[] data=response.getBytes(StandardCharsets.UTF_8);ex.getResponseHeaders().set("Content-Type","text/event-stream");
            ex.sendResponseHeaders(200,data.length);try(OutputStream out=ex.getResponseBody()){out.write(data);}
        }catch(Exception e){ex.close();}};
        model.createContext("/v1/messages",handler);model.createContext("/v1/responses",handler);model.start();
        try{
            PhoneChatClient.ConnectionFactory factory=url->{
                String intended=url.toString();
                if(!intended.equals("https://anthropic.example/v1/messages")&&!intended.equals("https://responses.example/v1/responses"))throw new IOException("unexpected model URL");
                HttpsURLConnection c=(HttpsURLConnection)new URL("https://localhost:"+model.getAddress().getPort()+url.getPath()).openConnection(Proxy.NO_PROXY);
                c.setSSLSocketFactory(ssl.getSocketFactory());return c;
            };
            KeyGenerator gen=KeyGenerator.getInstance("AES");gen.init(256);
            PhoneChatRepository phone=new PhoneChatRepository(storage.resolve("phone-protocols.bin").toFile(),gen.generateKey());
            PhoneChatRepository.Profile ap=phone.createProfile("Anthropic fixture","https://anthropic.example/v1","claude-fixture",AKEY,"anthropic_messages");
            PhoneChatRepository.Profile rp=phone.createProfile("Responses fixture","https://responses.example/v1","responses-fixture",RKEY,"openai_responses");
            String id=phone.createChat(ap.id).id;phone.attachWorkspace(id,"fixture");
            WorkspaceExecutionClient workspace=new WorkspaceExecutionClient("fixture",origin,token);
            List<String> approvals=new ArrayList<>();
            PhoneChatClient.Listener listener=new PhoneChatClient.Listener(){
                public void onDelta(String text){}
                public boolean approveTool(String name,String description,PhoneChatClient.Cancellation cancellation){
                    if(!description.contains(root.toString()))throw new AssertionError("approval lacked exact workspace");
                    approvals.add(name);return true;
                }
            };
            responses.add(anthropicTool());responses.add(anthropicText());
            PhoneChatRepository.Chat chat=PhoneChatClient.sendInternal(phone,id,"create using Anthropic",workspace,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(Files.readString(root.resolve("from-anthropic.txt")).equals("native anthropic write"),"Anthropic Messages SSE real broker file write");
            check(chat.id.equals(id)&&chat.messages.size()==2&&approvals.equals(List.of("write_file")),"one conversation, actual approval and persisted answer");
            check(requests.get(0).has("tools")&&requests.get(1).toString().contains("tool_result"),"Anthropic actual tool result format");
            phone.selectModel(id,rp.id,"responses-fixture");
            responses.add(responsesTool());responses.add(responsesText());
            chat=PhoneChatClient.sendInternal(phone,id,"create using Responses",workspace,false,new PhoneChatClient.Cancellation(),listener,factory);
            check(Files.readString(root.resolve("from-responses.txt")).equals("native responses write"),"OpenAI Responses SSE real broker file write");
            check(chat.id.equals(id)&&chat.messages.size()==4&&phone.chats().size()==1&&approvals.size()==2,"switch provider preserves history and workspace");
            check(requests.get(2).toString().contains("create using Anthropic")&&!requests.get(2).toString().contains("toolu_a"),"history preserved as text; old native tool IDs not replayed");
            check(requests.get(3).toString().contains("function_call_output")&&requests.get(3).toString().contains("call_r"),"Responses receives real tool result in native format");
            check(auth.equals(List.of(AKEY,AKEY,"Bearer "+RKEY,"Bearer "+RKEY)),"separate exact protocol headers and credentials");
            check(requests.stream().noneMatch(r->r.toString().contains(token)||r.toString().contains(AKEY)||r.toString().contains(RKEY)),"credentials never present in model request bodies");
            check(responses.isEmpty(),"no retry and no extra model request");
            System.out.println("NATIVE_PROTOCOLS_REAL_BROKER_OK "+n);
        }finally{model.stop(0);pool.shutdownNow();}
    }
}
