package su.accordcode.work;
import com.sun.net.httpserver.HttpServer;
import java.net.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
public class OpenRouterOAuthFixture {
    static int checks;
    static void ok(boolean v){if(!v)throw new AssertionError("check "+checks);checks++;}
    static void rejected(String raw,int p,String path,String state){try{OpenRouterOAuth.parseRequest(raw,p,path,state);throw new AssertionError("accepted");}catch(IllegalArgumentException ex){checks++;}}
    static String request(String path,String q,String host){return "GET "+path+"?"+q+" HTTP/1.1\r\nHost: "+host+"\r\n\r\n";}
    static Map<String,String> query(String u)throws Exception{
        Map<String,String> m=new HashMap<>();
        for(String s:new URI(u).getRawQuery().split("&")){int i=s.indexOf('=');m.put(s.substring(0,i),URLDecoder.decode(s.substring(i+1),"UTF-8"));}return m;
    }
    static int get(String u)throws Exception{HttpURLConnection c=(HttpURLConnection)new URL(u).openConnection(Proxy.NO_PROXY);try{return c.getResponseCode();}finally{c.disconnect();}}
    public static void main(String[] args)throws Exception{
        AtomicInteger posts=new AtomicInteger();
        AtomicReference<Map<String,Object>> payload=new AtomicReference<>();
        AtomicInteger status=new AtomicInteger(200);
        HttpServer mock=HttpServer.create(new InetSocketAddress("127.0.0.1",0),0);
        mock.createContext("/exchange",e->{posts.incrementAndGet();payload.set(AuthJson.parseObject(new String(e.getRequestBody().readAllBytes(),StandardCharsets.UTF_8)));byte[] b="{\"key\":\"sk-or-v1-fixtureOnlyNotARealSecret123\"}".getBytes(StandardCharsets.UTF_8);e.getResponseHeaders().set("Location","http://127.0.0.1:"+mock.getAddress().getPort()+"/unexpected");e.sendResponseHeaders(status.get(),b.length);e.getResponseBody().write(b);e.close();});
        mock.createContext("/unexpected",e->{throw new AssertionError("redirect followed");});mock.start();
        ExecutorService workers=Executors.newCachedThreadPool();
        try{
            try(OpenRouterOAuth a=new OpenRouterOAuth(true)){
                Map<String,String> q=query(a.authUrl());String callback=q.get("callback_url"),state=q.get("state");
                URI cb=new URI(callback);int p=cb.getPort();String path=cb.getPath(),host="127.0.0.1:"+p;
                ok(q.get("code_challenge_method").equals("S256")&&!q.containsKey("code_verifier")&&state.length()==43);
                rejected(request(path,"state=wrong&code=x",host),p,path,state);
                rejected(request(path,"state="+state+"&code=a&code=b",host),p,path,state);
                rejected(request(path,"state="+state+"&code=a","attacker.test"),p,path,state);
                rejected(request("/wrong","state="+state+"&code=a",host),p,path,state);
                rejected(request(path,"state="+state+"&code=a&iss=https%3A%2F%2Fwrong.test",host),p,path,state);
                Future<String> f=workers.submit(a::awaitCode);
                ok(get(callback+"?state=wrong&code=x")==400);ok(posts.get()==0);
                ok(get(callback+"?state="+state+"&code=fixture-code")==200);
                ok(f.get(3,TimeUnit.SECONDS).equals("fixture-code"));
                URL endpoint=new URL("http://127.0.0.1:"+mock.getAddress().getPort()+"/exchange");
                ok(a.exchangeAt("fixture-code",endpoint).startsWith("sk-or-"));
                ok(ProviderAuthCrypto.pkceS256Challenge((String)payload.get().get("code_verifier")).equals(q.get("code_challenge")));ok(posts.get()==1);
                try{a.exchangeAt("fixture-code",endpoint);throw new AssertionError();}catch(IOException e){checks++;}
            }
            try(OpenRouterOAuth b=new OpenRouterOAuth(true)){
                Map<String,String> q=query(b.authUrl());Future<String> f=workers.submit(b::awaitCode);
                get(b.callback()+"?state="+q.get("state")+"&code=next");ok(f.get(3,TimeUnit.SECONDS).equals("next"));
                status.set(302);
                try{b.exchangeAt("next",new URL("http://127.0.0.1:"+mock.getAddress().getPort()+"/exchange"));throw new AssertionError();}catch(IOException ex){checks++;}
                ok(posts.get()==2);
            }
            try(OpenRouterOAuth c=new OpenRouterOAuth(true)){
                Future<String> pending=workers.submit(c::awaitCode);c.close();
                try{pending.get(3,TimeUnit.SECONDS);throw new AssertionError();}catch(ExecutionException e){checks++;}
            }
        }finally{workers.shutdownNow();mock.stop(0);}
        System.out.println("OPENROUTER_OAUTH_FIXTURE_OK "+checks);
    }
}
