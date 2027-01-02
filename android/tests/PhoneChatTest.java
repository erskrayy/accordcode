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
import javax.net.ssl.*;
import org.json.*;

/** Host integration over a local TLS server; fake keys only, never provider network. */
public final class PhoneChatTest {
    private static int n;
    private static final String KEY="fixture-private-api-key-abcdef", BASE="https://provider.example/v1";
    private static void check(boolean ok,String label){if(!ok)throw new AssertionError(label);System.out.println("ok "+(++n)+" "+label);}
    private static void fails(Throwing call,String label)throws Exception{try{call.run();throw new AssertionError(label+" accepted");}catch(IOException|IllegalArgumentException expected){check(!String.valueOf(expected.getMessage()).contains(KEY),label);}}
    interface Throwing{void run()throws Exception;}
    private static String chunk(String text)throws Exception{return "data: "+new JSONObject().put("choices",new JSONArray().put(new JSONObject().put("delta",new JSONObject().put("content",text)).put("finish_reason",JSONObject.NULL))).toString()+"\n\n";}
    private static String done(){return "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";}
    static class Reply {
        final int status;final String type,body;
        Reply(int status,String type,String body){this.status=status;this.type=type;this.body=body;}
    }
    public static void main(String[] args)throws Exception {
        Path temp=Files.createTempDirectory("phone-chat-fixture-");ExecutorService executor=Executors.newCachedThreadPool();HttpsServer server=null;
        try {
            char[] pass="fixture-pass".toCharArray();KeyStore ks=KeyStore.getInstance("PKCS12");try(InputStream in=Files.newInputStream(Paths.get(args[0]))){ks.load(in,pass);}
            KeyManagerFactory km=KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());km.init(ks,pass);TrustManagerFactory tm=TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());tm.init(ks);SSLContext tls=SSLContext.getInstance("TLS");tls.init(km.getKeyManagers(),tm.getTrustManagers(),null);
            server=HttpsServer.create(new InetSocketAddress(InetAddress.getLoopbackAddress(),0),0);server.setHttpsConfigurator(new HttpsConfigurator(tls));server.setExecutor(executor);
            BlockingQueue<Reply> replies=new LinkedBlockingQueue<>();List<JSONObject> requests=Collections.synchronizedList(new ArrayList<>());List<String> auth=Collections.synchronizedList(new ArrayList<>());
            server.createContext("/v1/chat/completions",exchange->{try{
                auth.add(exchange.getRequestHeaders().getFirst("Authorization"));byte[] body=exchange.getRequestBody().readAllBytes();requests.add(new JSONObject(new String(body,StandardCharsets.UTF_8)));Reply reply=replies.poll(5,TimeUnit.SECONDS);if(reply==null)throw new IOException();
                exchange.getResponseHeaders().set("Content-Type",reply.type);if(reply.status==302)exchange.getResponseHeaders().set("Location","https://do-not-follow.invalid/");
                byte[] bytes=reply.body.getBytes(StandardCharsets.UTF_8);exchange.sendResponseHeaders(reply.status,bytes.length);try(OutputStream out=exchange.getResponseBody()){out.write(bytes);}
            }catch(Exception ignored){exchange.close();}});server.start();int port=server.getAddress().getPort();
            // Production still validates and selects the exact HTTPS endpoint.
            // Only this test factory redirects transport to an authenticated local TLS fixture.
            PhoneChatClient.ConnectionFactory factory=url->{if(!url.toString().equals(BASE+"/chat/completions"))throw new IOException("unexpected endpoint");HttpsURLConnection c=(HttpsURLConnection)new URL("https://localhost:"+port+"/v1/chat/completions").openConnection(Proxy.NO_PROXY);c.setSSLSocketFactory(tls.getSocketFactory());return c;};
            KeyGenerator gen=KeyGenerator.getInstance("AES");gen.init(256);SecretKey key=gen.generateKey();File file=temp.resolve("phone-chat.bin").toFile();PhoneChatRepository store=new PhoneChatRepository(file,key);
            check(store.profiles().isEmpty()&&store.chats().isEmpty(),"empty isolated repository");
            for(String bad:new String[]{"http://provider.example/v1","https://127.0.0.1/v1","https://localhost/v1","https://user:pass@provider.example/v1","https://provider.example/v1?api_key=no","https://provider.example/a/../v1"})fails(()->store.createProfile("Bad",bad,"m",KEY),"reject unsafe endpoint");
            PhoneChatRepository.Profile profile=store.createProfile("Fixture",BASE+"/","model-fixture",KEY);check(profile.baseUrl.equals(BASE),"explicit exact base endpoint and model");
            PhoneChatRepository.Chat chat=store.createChat(profile.id);store.saveDraft(chat.id,"first prompt");check(store.draft(chat.id).equals("first prompt"),"draft encrypted and recalled");
            replies.add(new Reply(200,"text/event-stream",chunk("hello ")+chunk(KEY.substring(0,12))+chunk(KEY.substring(12))+chunk(" world")+done()));StringBuilder live=new StringBuilder();
            chat=PhoneChatClient.sendInternal(store,chat.id,"first prompt",new PhoneChatClient.Cancellation(),live::append,factory);
            check(chat.messages.size()==2&&chat.messages.get(1).status.equals("complete")&&chat.messages.get(1).text.equals("hello ███ world"),"successful SSE and split key echo redacted before persistence");
            check(live.toString().equals("hello ███ world")&&!live.toString().contains(KEY),"split key never reaches UI callback");
            check(store.draft(chat.id).isEmpty(),"accepted durable send clears matching draft");
            check(requests.get(0).getString("model").equals("model-fixture")&&requests.get(0).getJSONArray("messages").length()==1&&!requests.get(0).has("tools")&&!requests.get(0).has("tool_choice")&&auth.get(0).equals("Bearer "+KEY),"exact API key endpoint, model, no tools or spoof headers");
            String raw=new String(Files.readAllBytes(file.toPath()),StandardCharsets.ISO_8859_1);check(!raw.contains(KEY)&&!raw.contains("first prompt")&&!raw.contains("hello"),"encrypted file contains no plaintext API key or chat text");
            final String chatId=chat.id;PhoneChatRepository reopened=new PhoneChatRepository(file,key);check(reopened.chat(chatId).messages.get(1).text.equals("hello ███ world"),"AES-GCM restart reconstructs local history");
            byte[] unchanged=Files.readAllBytes(file.toPath());fails(()->new PhoneChatRepository(file,gen.generateKey()),"wrong key refuses recovery");check(Arrays.equals(unchanged,Files.readAllBytes(file.toPath())),"wrong-key failure does not overwrite encrypted data");
            replies.add(new Reply(302,"text/plain","redirect body secret "+KEY));fails(()->PhoneChatClient.sendInternal(store,chatId,"redirect prompt",new PhoneChatClient.Cancellation(),null,factory),"redirect refused with sanitized error");check(requests.size()==2,"no redirect or automatic retry");
            replies.add(new Reply(401,"application/json","{\"error\":\""+KEY+"\"}"));fails(()->PhoneChatClient.sendInternal(store,chatId,"auth prompt",new PhoneChatClient.Cancellation(),null,factory),"provider error body not exposed");
            replies.add(new Reply(200,"text/event-stream",chunk("partial answer") ));fails(()->PhoneChatClient.sendInternal(store,chatId,"partial prompt",new PhoneChatClient.Cancellation(),null,factory),"unfinished stream reported");PhoneChatRepository.Chat partial=store.chat(chatId);check(partial.messages.get(partial.messages.size()-1).status.equals("partial"),"partial answer stored with honest status");
            replies.add(new Reply(200,"text/event-stream","data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"x\"}]},\"finish_reason\":null}]}\n\n"));fails(()->PhoneChatClient.sendInternal(store,chatId,"tool prompt",new PhoneChatClient.Cancellation(),null,factory),"tool call refused, not executed");
            replies.add(new Reply(200,"application/json",new JSONObject().put("choices",new JSONArray().put(new JSONObject().put("message",new JSONObject().put("role","assistant").put("content","JSON says "+KEY)).put("finish_reason","stop"))).toString()));
            PhoneChatRepository.Chat jsonResult=PhoneChatClient.sendInternal(store,chatId,"next prompt",new PhoneChatClient.Cancellation(),null,factory);
            check(jsonResult.messages.get(jsonResult.messages.size()-1).text.equals("JSON says ███"),"nonstream JSON key echo redacted");
            JSONArray context=requests.get(requests.size()-1).getJSONArray("messages");check(context.length()==3&&context.getJSONObject(0).getString("content").equals("first prompt")&&context.getJSONObject(2).getString("content").equals("next prompt"),"only complete previous pair sent; failed/partial tool attempts not silently replayed");
            int before=requests.size(),messagesBefore=jsonResult.messages.size();PhoneChatClient.Cancellation cancelled=new PhoneChatClient.Cancellation();cancelled.cancel();fails(()->PhoneChatClient.sendInternal(store,chatId,"never sent",cancelled,null,factory),"prior cancellation refuses send");check(requests.size()==before&&store.chat(chatId).messages.size()==messagesBefore,"prior cancellation does not mutate or send");
            replies.add(new Reply(200,"text/event-stream",chunk("stop me")+chunk("not shown")+done()));PhoneChatClient.Cancellation stop=new PhoneChatClient.Cancellation();fails(()->PhoneChatClient.sendInternal(store,chatId,"cancel now",stop,delta->stop.cancel(),factory),"live cancel stops future text");PhoneChatRepository.Chat stopped=store.chat(chatId);check(stopped.messages.get(stopped.messages.size()-1).status.equals("cancelled")&&!stopped.messages.get(stopped.messages.size()-1).text.contains("not shown"),"cancelled response stored honestly");
            store.saveDraft(chatId,"unsent draft");store.begin(chatId,"interrupted turn");store.checkpoint(chatId,"durable partial","pending");fails(()->store.removeProfile(profile.id),"cannot remove active profile");
            PhoneChatRepository recovered=new PhoneChatRepository(file,key);PhoneChatRepository.Chat restored=recovered.chat(chatId);check(restored.messages.get(restored.messages.size()-1).status.equals("partial")&&restored.messages.get(restored.messages.size()-1).text.equals("durable partial")&&recovered.draft(chatId).equals("unsent draft"),"process-death recovery preserves incomplete response and draft");
            recovered.removeProfile(profile.id);check(recovered.profiles().isEmpty()&&recovered.chat(chatId).messages.size()>0,"provider removal preserves independent history");fails(()->recovered.begin(chatId,"not sent"),"removed provider cannot silently switch");
            check(auth.stream().allMatch(s->s.equals("Bearer "+KEY)),"all test mock calls used exact selected provider key only");
            System.out.println(n+" Phone chat checks passed");
        }finally{if(server!=null)server.stop(0);executor.shutdownNow();try(java.util.stream.Stream<Path> paths=Files.walk(temp)){paths.sorted(Comparator.reverseOrder()).forEach(path->{try{Files.delete(path);}catch(IOException ignored){}});}}
    }
}
