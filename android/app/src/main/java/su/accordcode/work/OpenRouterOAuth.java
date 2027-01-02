package su.accordcode.work;

import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.*;

/** Phone-only OpenRouter public OAuth PKCE. No inference and no workspace transport. */
final class OpenRouterOAuth implements Closeable {
    static final String BASE="https://openrouter.ai/api/v1";
    static final String AUTH="https://openrouter.ai/auth";
    static final String EXCHANGE=BASE+"/auth/keys";
    static final long TTL_MS=600000;
    private final ServerSocket server;
    private final boolean allowLoopbackForTest;
    private final String state=ProviderAuthCrypto.randomToken();
    private final String path="/accordcode/"+ProviderAuthCrypto.randomToken();
    private String verifier=ProviderAuthCrypto.randomToken();
    private volatile boolean closed;
    private volatile Socket current;
    private volatile HttpURLConnection connection;
    private boolean consumed;
    private final long deadline=System.nanoTime()+TTL_MS*1000000L;
    OpenRouterOAuth() throws IOException {this(false);}
    OpenRouterOAuth(boolean allowLoopbackForTest) throws IOException {
        this.allowLoopbackForTest=allowLoopbackForTest;
        server=new ServerSocket();
        try {server.setReuseAddress(false);server.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"),0),4);}
        catch(IOException e){server.close();throw e;}
    }
    String callback(){return "http://127.0.0.1:"+server.getLocalPort()+path;}
    synchronized String authUrl() throws IOException {
        if(closed||consumed||expired())throw fail();
        return AUTH+"?callback_url="+enc(callback())+"&code_challenge="+ProviderAuthCrypto.pkceS256Challenge(verifier)+"&code_challenge_method=S256&state="+state+"&key_label=AccordCode";
    }
    private static String enc(String x)throws IOException{return URLEncoder.encode(x,"UTF-8");}
    boolean expired(){return System.nanoTime()-deadline>=0;}
    private static IOException fail(){return new IOException("OpenRouter authorization was cancelled, expired or could not be verified.");}
    String awaitCode()throws IOException {
        while(!closed&&!expired()){
            try{
                server.setSoTimeout(1000);
                try(Socket s=server.accept()){
                    current=s;
                    if(closed)throw fail();
                    try {
                        s.setSoTimeout(2000);
                        String code=parseRequest(readHeaders(s.getInputStream()),server.getLocalPort(),path,state);
                        synchronized(this){if(closed||expired()||consumed)throw fail();consumed=true;}
                        respond(s,200,"Authorization received. Return to AccordCode to check the result.");
                        server.close();
                        return code;
                    } catch(IllegalArgumentException|IOException e){if(closed||expired()||consumed)throw fail();respond(s,400,"Invalid or unrelated authorization request.");}
                    finally {current=null;}
                }
            }catch(SocketTimeoutException ignored){}
        }
        throw fail();
    }
    private static String readHeaders(InputStream in)throws IOException {
        ByteArrayOutputStream out=new ByteArrayOutputStream();
        int tail=0;long until=System.nanoTime()+3000000000L;
        while(out.size()<8192 && System.nanoTime()<until){
            int b=in.read();if(b==-1)break;out.write(b);
            tail=(tail<<8)|b;
            if(tail==0x0d0a0d0a)return new String(out.toByteArray(),StandardCharsets.ISO_8859_1);
        }
        throw new IllegalArgumentException("Invalid callback.");
    }
    static String parseRequest(String raw,int port,String path,String state){
        String[] lines=raw.split("\\r\\n");
        if(lines.length<2||!lines[0].startsWith("GET ")||!lines[0].endsWith(" HTTP/1.1"))throw new IllegalArgumentException("Invalid callback.");
        String target=lines[0].substring(4,lines[0].length()-9);
        URI u=URI.create(target);
        if(u.isAbsolute()||u.getRawAuthority()!=null||u.getRawFragment()!=null||!path.equals(u.getRawPath())||u.getRawQuery()==null)throw new IllegalArgumentException("Invalid callback.");
        int hosts=0;
        for(int i=1;i<lines.length;i++){
            int sep=lines[i].indexOf(':');
            if(sep<=0||Character.isWhitespace(lines[i].charAt(0)))throw new IllegalArgumentException("Invalid callback.");
            if(lines[i].substring(0,sep).equalsIgnoreCase("Host")){
                hosts++;
                if(!lines[i].substring(sep+1).trim().equals("127.0.0.1:"+port))throw new IllegalArgumentException("Invalid callback.");
            }
        }
        if(hosts!=1)throw new IllegalArgumentException("Invalid callback.");
        Map<String,String> params=new HashMap<>();
        for(String p:u.getRawQuery().split("&",-1)){
            int eq=p.indexOf('=');
            if(eq<1)throw new IllegalArgumentException("Invalid callback.");
            try{
                String k=URLDecoder.decode(p.substring(0,eq),"UTF-8"),v=URLDecoder.decode(p.substring(eq+1),"UTF-8");
                if(params.put(k,v)!=null)throw new IllegalArgumentException("Invalid callback.");
            }catch(UnsupportedEncodingException impossible){throw new AssertionError();}
        }
        if(!ProviderAuthCrypto.constantTimeEquals(state,params.get("state"))||params.containsKey("error")||params.get("code")==null||!params.get("code").matches("[A-Za-z0-9._~\\-]{1,2048}"))throw new IllegalArgumentException("Invalid callback.");
        if(params.containsKey("iss")&&!"https://openrouter.ai".equals(params.get("iss")))throw new IllegalArgumentException("Invalid callback.");
        return params.get("code");
    }
    private static void respond(Socket socket,int status,String message){
        try{
            byte[] body=message.getBytes(StandardCharsets.UTF_8);
            OutputStream out=socket.getOutputStream();
            out.write(("HTTP/1.1 "+status+(status==200?" OK":" Bad Request")+"\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: "+body.length+"\r\n\r\n").getBytes(StandardCharsets.US_ASCII));
            out.write(body);out.flush();
        }catch(IOException ignored){}
    }
    String exchange(String code)throws IOException {return exchangeAt(code,new URL(EXCHANGE));}
    /** Package-private loopback fixture only; production uses exchange(). */
    String exchangeAt(String code,URL url)throws IOException {
        String v;
        synchronized(this){if(closed||expired()||!consumed||verifier==null)throw fail();v=verifier;verifier=null;}
        if(!EXCHANGE.equals(url.toExternalForm())&&!(allowLoopbackForTest&&"http".equals(url.getProtocol())&&"127.0.0.1".equals(url.getHost())))throw fail();
        HttpURLConnection c=(HttpURLConnection)url.openConnection(Proxy.NO_PROXY);
        connection=c;
        try{
            if(closed||expired())throw fail();
            c.setInstanceFollowRedirects(false);c.setConnectTimeout(15000);c.setReadTimeout(15000);c.setUseCaches(false);
            c.setRequestMethod("POST");c.setDoOutput(true);c.setRequestProperty("Content-Type","application/json");c.setRequestProperty("Accept","application/json");
            Map<String,Object> body=new LinkedHashMap<>();
            body.put("code",code);body.put("code_verifier",v);body.put("code_challenge_method","S256");
            byte[] request=AuthJson.stringify(body).getBytes(StandardCharsets.UTF_8);
            try{c.setFixedLengthStreamingMode(request.length);try(OutputStream out=c.getOutputStream()){out.write(request);}}
            finally{ProviderAuthCrypto.wipe(request);}
            int responseStatus=c.getResponseCode();if(responseStatus<200||responseStatus>299||closed||expired())throw fail();
            ByteArrayOutputStream result=new ByteArrayOutputStream();
            try(InputStream in=c.getInputStream()){
                byte[] b=new byte[2048];int n;
                while((n=in.read(b))!=-1){if(closed||expired()||result.size()+n>65536)throw fail();result.write(b,0,n);}
            }
            byte[] bytes=result.toByteArray();
            try{
                String key=AuthJson.optString(AuthJson.parseObject(new String(bytes,StandardCharsets.UTF_8)),"key");
                if(key==null||!key.matches("sk-or-[A-Za-z0-9_-]{16,512}"))throw fail();
                if(closed||expired())throw fail();
                return key;
            }catch(IllegalArgumentException e){throw fail();}finally{ProviderAuthCrypto.wipe(bytes);}
        }catch(IOException e){throw fail();}
        finally{connection=null;c.disconnect();}
    }
    public synchronized void close(){
        closed=true;verifier=null;
        try{server.close();}catch(IOException ignored){}
        Socket s=current;if(s!=null)try{s.close();}catch(IOException ignored){}
        HttpURLConnection c=connection;if(c!=null)c.disconnect();
    }
}
