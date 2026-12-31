package qa.accordcode.android;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.TimeUnit;
public final class FixtureSelfTest {
    static int checks;
    static void ok(boolean b){if(!b)throw new AssertionError("fixture assertion "+(checks+1));checks++;}
    static Socket request(Fixture f,String verb,String path,boolean token,String body)throws Exception{
        Socket s=new Socket("127.0.0.1",f.port());s.setSoTimeout(3500);
        byte[] bytes=body.getBytes(StandardCharsets.UTF_8);
        s.getOutputStream().write((verb+" "+path+" HTTP/1.1\r\nHost: 127.0.0.1\r\n"+
            (token?"Authorization: Bearer "+Fixture.TOKEN+"\r\n":"")+"Content-Length: "+bytes.length+"\r\n\r\n").getBytes(StandardCharsets.US_ASCII));
        s.getOutputStream().write(bytes);s.getOutputStream().flush();return s;
    }
    static String response(Fixture f,String method,String path,boolean auth)throws Exception{
        try(Socket s=request(f,method,path,auth,"{}")){return new String(s.getInputStream().readAllBytes(),StandardCharsets.UTF_8);}
    }
    public static void main(String[] args)throws Exception{
        try(Fixture f=new Fixture(0)){
            ok(f.server.getInetAddress().isLoopbackAddress());
            ok(response(f,"GET","/api/v1/version",false).contains("\"api_version\":\"v1\""));ok(f.checks.get()==1);
            ok(response(f,"POST","/api/v1/devices/pair",false).contains(Fixture.TOKEN));ok(f.pairs.get()==1);
            ok(response(f,"GET","/api/v1/devices/me",false).startsWith("HTTP/1.1 401"));
            ok(response(f,"GET","/api/v1/devices/me",true).contains("\"role\":\"device\""));
            ok(response(f,"GET","/api/v1/harnesses",true).contains("\"client\":\"codex\""));
            ok(response(f,"GET","/api/v1/unknown",true).startsWith("HTTP/1.1 404"));
            f.offline=true;ok(response(f,"GET","/api/v1/version",false).startsWith("HTTP/1.1 503"));ok(f.checks.get()==1);
            f.offline=false;ok(response(f,"GET","/",false).contains("QA workspace"));ok(response(f,"GET","/api/v1/version",false).startsWith("HTTP/1.1 200"));
            String payload="{\"client\":\"codex\",\"action\":\"install\",\"confirm\":true}";
            try(Socket s=request(f,"POST","/api/v1/harnesses/install",true,payload)){
                ok(f.accepted.await(2,TimeUnit.SECONDS));ok(f.posts.get()==1);ok(payload.equals(f.lastPayload));
                f.release.countDown();ok(s.getInputStream().read()==-1);ok(f.dropped.await(1,TimeUnit.SECONDS));
            }
            ok(f.posts.get()==1&&f.bad.isEmpty());
            try(Socket s=request(f,"POST","/api/v1/harnesses/install",true,payload)){ok(s.getInputStream().read()==-1);}
            ok(f.posts.get()==2); // positive control: independently observable duplicates are not hidden by fixture
        }
        System.out.println("PASS "+checks+" fixture transport/counting assertions (JVM only; not Android acceptance)");
    }
}
