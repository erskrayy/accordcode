package su.accordcode.work;

import com.sun.net.httpserver.HttpServer;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicInteger;
import org.json.JSONObject;

/** Mock private engine; no actual client downloads, subscriptions or terminal commands. */
public final class HarnessApiTest{
    static int checks;
    static void ok(boolean value){checks++;if(!value)throw new AssertionError("Check "+checks);}
    static void reject(Action action)throws Exception{try{action.run();throw new AssertionError("Expected rejection");}catch(IllegalArgumentException ignored){checks++;}}
    interface Action{void run()throws Exception;}
    public static void main(String[] args)throws Exception{
        HttpServer server=HttpServer.create(new InetSocketAddress("127.0.0.1",0),0);
        AtomicInteger hits=new AtomicInteger(),cancel=new AtomicInteger();
        server.createContext("/api/v1/harnesses",exchange->{
            try{
                if(!"Bearer fixture".equals(exchange.getRequestHeaders().getFirst("Authorization"))){ApiTest.reply(exchange,403,"{}");return;}
                hits.incrementAndGet();String path=exchange.getRequestURI().getPath(),method=exchange.getRequestMethod();
                JSONObject body=method.equals("POST")?new JSONObject(new String(exchange.getRequestBody().readAllBytes(),StandardCharsets.UTF_8)):new JSONObject();
                String reply="{}";
                switch(path){
                    case "/api/v1/harnesses":reply="{\"harnesses\":[{\"client\":\"codex\",\"state\":\"managed\"}]}";break;
                    case "/api/v1/harnesses/install":
                        if(!body.getBoolean("confirm")||!body.getString("client").equals("codex")||!body.getString("action").equals("install"))throw new IllegalStateException();
                        reply="{\"id\":\"job-1\"}";break;
                    case "/api/v1/harnesses/jobs/job-1":reply="{\"state\":\"done\"}";break;
                    case "/api/v1/harnesses/terminal":
                        if(!body.getString("client").equals("opencode")||!body.getString("action").equals("run")||body.has("command")||body.has("project"))throw new IllegalStateException();
                        reply="{\"id\":\"pty-1\"}";break;
                    case "/api/v1/harnesses/terminal/pty-1/poll":reply="{\"frames\":[{\"type\":\"output\",\"data\":\"44GT\"}],\"closed\":false}";break;
                    case "/api/v1/harnesses/terminal/pty-1/input":
                        if(body.has("command"))throw new IllegalStateException();
                        if(body.getString("type").equals("cancel"))cancel.incrementAndGet();
                        break;
                    default:ApiTest.reply(exchange,404,"{}");return;
                }
                ApiTest.reply(exchange,200,reply);
            }catch(Exception e){ApiTest.reply(exchange,400,"{}");}
        });
        server.start();
        try{
            HarnessApi api=new HarnessApi(Endpoint.parse("http://127.0.0.1:"+server.getAddress().getPort()),"fixture");
            ok(api.status().getJSONObject(0).getString("client").equals("codex"));
            ok(api.install("codex","install").equals("job-1"));ok(api.job("job-1").getString("state").equals("done"));
            ok(api.start("opencode","run",24,80).equals("pty-1"));
            ok(api.poll("pty-1").getJSONArray("frames").getJSONObject(0).getString("data").equals("44GT"));
            api.input("pty-1",new JSONObject().put("type","input").put("data","Aw==").put("command","ignored"));checks++;
            api.input("pty-1",new JSONObject().put("type","resize").put("rows",30).put("cols",70));checks++;
            api.cancel("pty-1");ok(cancel.get()==1);ok(hits.get()==8);
            reject(()->api.start("bash","run",24,80));reject(()->api.start("codex","shell",24,80));
            reject(()->api.poll("../secret"));reject(()->api.install("claude","execute"));
            reject(()->api.input("pty-1",new JSONObject().put("type","input").put("data","x")));
            reject(()->api.input("pty-1",new JSONObject().put("type","shell")));
            reject(()->new HarnessApi(Endpoint.parse("https://example.org"),"fixture"));
            ok(!HarnessPolicy.base64(java.util.Base64.getEncoder().encodeToString(new byte[32769])));
            ok(HarnessPolicy.base64(java.util.Base64.getEncoder().encodeToString(new byte[32768])));
            ok(hits.get()==8);
        }finally{server.stop(0);}
        System.out.println("ANDROID_HARNESS_API_TEST_OK "+checks);
    }
}
