package qa.accordcode.android;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
/** Actual HTTP/1.1 fixture; loopback only. No outbound traffic and no commands. */
final class Fixture implements AutoCloseable {
    static final String TOKEN="qa-only-not-a-real-credential";
    final ServerSocket server;
    final AtomicInteger posts=new AtomicInteger(), checks=new AtomicInteger(), pairs=new AtomicInteger();
    final CountDownLatch accepted=new CountDownLatch(1), release=new CountDownLatch(1), dropped=new CountDownLatch(1);
    volatile boolean offline,closing;
    volatile String lastPayload="",bad="";
    final ExecutorService pool=Executors.newCachedThreadPool();
    Fixture(int port)throws Exception{
        server=new ServerSocket();server.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"),port));
        pool.execute(()->{try{while(!closing){Socket s=server.accept();pool.execute(()->serve(s));}}
            catch(Exception e){if(!closing)bad=e.getClass().getSimpleName();}});
    }
    int port(){return server.getLocalPort();}
    void serve(Socket client){
        try(Socket s=client){
            s.setSoTimeout(3500);
            BufferedInputStream in=new BufferedInputStream(s.getInputStream());
            String first=line(in);if(first.isEmpty())return;
            String[] req=first.split(" ",3);if(req.length!=3)return;
            String method=req[0],path=req[1].split("[?]",2)[0],auth="";int len=0;
            for(int i=0;;i++){if(i>=100)throw new IOException("header count");String h=line(in);
                if(h.isEmpty())break;int j=h.indexOf(':');if(j<=0)throw new IOException("header");
                String k=h.substring(0,j),v=h.substring(j+1).trim();
                if(k.equalsIgnoreCase("Content-Length"))len=Integer.parseInt(v);
                if(k.equalsIgnoreCase("Authorization"))auth=v;}
            if(len<0||len>8192)throw new IOException("length");
            byte[] data=new byte[len];new DataInputStream(in).readFully(data);
            int status=200;String body="{}",type="application/json";
            if(offline){status=503;}
            else if("GET".equals(method)&&path.equals("/api/v1/version")){
                checks.incrementAndGet();body="{\"name\":\"accordcode\",\"api_version\":\"v1\",\"version\":\"0.0.1-qa\"}";
            }else if("POST".equals(method)&&path.equals("/api/v1/devices/pair")){
                pairs.incrementAndGet();body="{\"token\":\""+TOKEN+"\"}";
            }else if(path.startsWith("/api/v1/")&&!auth.equals("Bearer "+TOKEN)){status=401;}
            else if("GET".equals(method)&&path.equals("/api/v1/devices/me")){
                body="{\"status\":\"approved\",\"role\":\"device\",\"device_id\":\"qa-device\"}";
            }else if("GET".equals(method)&&path.equals("/api/v1/harnesses")){
                body="{\"harnesses\":[{\"client\":\"codex\",\"state\":\"not_installed\",\"memory_ok\":true}]}";
            }else if("POST".equals(method)&&path.equals("/api/v1/harnesses/install")){
                lastPayload=new String(data,StandardCharsets.UTF_8);posts.incrementAndGet();accepted.countDown();
                release.await(5,TimeUnit.SECONDS);dropped.countDown();return; // commit observed; deliberately no HTTP acknowledgement
            }else if("GET".equals(method)&&!path.startsWith("/api/")){
                type="text/html";body="<!doctype html><title>QA fixture</title><p>QA workspace</p>";
            }else status=404;
            byte[] bytes=body.getBytes(StandardCharsets.UTF_8);OutputStream out=s.getOutputStream();
            out.write(("HTTP/1.1 "+status+" Fixture\r\nContent-Type: "+type+"\r\nContent-Length: "+bytes.length+"\r\nConnection: close\r\n\r\n").getBytes(StandardCharsets.US_ASCII));out.write(bytes);out.flush();
        }catch(Exception e){if(!closing && !(e instanceof SocketException))bad=e.getClass().getSimpleName();}
    }
    static String line(InputStream in)throws IOException{
        ByteArrayOutputStream out=new ByteArrayOutputStream();for(int i=0;i<8192;i++){
            int b=in.read();if(b==-1||b=='\n')return out.toString("US-ASCII").trim();out.write(b);
        }throw new IOException("line length");
    }
    public void close()throws IOException{closing=true;release.countDown();server.close();pool.shutdownNow();}
}
