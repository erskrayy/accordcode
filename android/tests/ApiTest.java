package su.accordcode.work;

import com.sun.net.httpserver.HttpServer;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicInteger;
import org.json.JSONObject;

/** Uses a disposable loopback fixture and dummy tokens; no network provider is called. */
public final class ApiTest {
    public static void main(String[] args) throws Exception {
        HttpServer s=HttpServer.create(new InetSocketAddress("127.0.0.1",0),0);
        AtomicInteger leaked = new AtomicInteger(), requests=new AtomicInteger();
        s.createContext("/api/v1/version", e->{reply(e,200,"{\"api_version\":\"v1\",\"name\":\"accordcode\"}");});
        s.createContext("/api/v1/devices/me",e->{
            if(!"Bearer dummy_token".equals(e.getRequestHeaders().getFirst("Authorization"))) {reply(e,403,"{}");return;}
            requests.incrementAndGet(); reply(e,200,"{\"role\":\"device\",\"status\":\"pending\"}");
        });
        s.createContext("/api/v1/devices/pair",e->{
            String body=new String(e.getRequestBody().readAllBytes(),StandardCharsets.UTF_8);
            if(e.getRequestHeaders().containsKey("Authorization")||!e.getRequestMethod().equals("POST")
                ||!new JSONObject(body).optString("code").equals("dummy_code")){reply(e,403,"{}");return;}
            requests.incrementAndGet();reply(e,201,"{\"token\":\"dummy_token\",\"status\":\"pending\"}");
        });
        s.createContext("/api/v1/redirect",e->{e.getResponseHeaders().add("Location","/leak");reply(e,302,"{}");});
        s.createContext("/leak",e->{leaked.incrementAndGet();reply(e,200,"{}");});
        s.createContext("/api/v1/large",e->{reply(e,200," ".repeat(65537));});
        s.start();
        try{
            ApiClient c=new ApiClient(Endpoint.parse("http://127.0.0.1:"+s.getAddress().getPort()));
            c.verifyServer();
            JSONObject p=c.post("/devices/pair",null,new JSONObject().put("code","dummy_code").put("name","test"));
            check(p.getString("token").equals("dummy_token"),"pair response");
            check(c.get("/devices/me",p.getString("token")).getString("status").equals("pending"),"pending status");
            expectFailure(()->c.get("/devices/me","dummy wrong"));
            expectFailure(()->c.get("/devices/me","dummy\r\nheader:evil"));
            expectFailure(()->c.get("/redirect","dummy_token"));
            expectFailure(()->c.get("/large","dummy_token"));
            try{c.get("/not-found","dummy_token");throw new AssertionError("Expected HTTP 404");}
            catch(ApiClient.HttpFailure missing){check(missing.status==404,"typed missing status");}
            try{c.get("/redirect","dummy_token");throw new AssertionError("Expected HTTP 302");}
            catch(ApiClient.HttpFailure redirect){check(redirect.status==302,"typed redirect refusal");}
            check(leaked.get()==0&&requests.get()==2,"request/redirect count");
            System.out.println("ANDROID_API_TEST_OK 9");
        } finally{s.stop(0);}
    }
    static void expectFailure(Check action)throws Exception{
        boolean rejected=false;
        try{action.run();}catch(java.io.IOException|IllegalArgumentException expected){rejected=true;}
        check(rejected,"unsafe request accepted");
    }
    interface Check{void run()throws Exception;}
    static void check(boolean yes,String text){if(!yes)throw new AssertionError(text);}
    static void reply(com.sun.net.httpserver.HttpExchange e,int code,String data)throws java.io.IOException{
        byte[] b=data.getBytes(StandardCharsets.UTF_8);e.getResponseHeaders().set("Content-Type","application/json");
        e.sendResponseHeaders(code,b.length);try(java.io.OutputStream out=e.getResponseBody()){out.write(b);}
    }
}
