package su.accordcode.work;

public final class EndpointTest {
    public static void main(String[] args) {
        int passed=0;
        String[][] good={
            {"http://127.0.0.1:8787/", "http://127.0.0.1:8787"},
            {"http://127.0.0.1:80", "http://127.0.0.1"},
            {"HTTPS://example.com:443", "https://example.com"},
            {"https://EXAMPLE.COM:8443/", "https://example.com:8443"},
            {"https://[2001:db8::1]:443", "https://[2001:db8::1]"},
        };
        for(String[] x:good){
            Endpoint e=Endpoint.parse(x[0]);check(e.origin.equals(x[1]),"normalization");passed++;
        }
        String[] bad={"http://remote.example","http://localhost:8787","http://127.0.0.2","http://127.1:80",
            "https://user@example.com","https://example.com/path","https://example.com/?token=secret",
            "https://example.com/#secret","https://example.com.","https://example.com:0","https://example.com:65536",
            "https://example.com:","https://example.com:00443","https://exa%mple.com","ftp://example.com",
            "file:///storage","javascript:alert(1)","http://127.0.0.1@remote.example","https://example.com\\@evil.example"};
        for(String x:bad){
            boolean rejected=false;
            try{Endpoint.parse(x);}catch(IllegalArgumentException expected){rejected=true;}
            check(rejected,"invalid origin accepted: "+x);passed++;
        }
        Endpoint e=Endpoint.parse("https://EXAMPLE.com:443");
        for(String x:new String[]{"https://example.com/a.js","https://example.com:443/api/v1/sessions?workspace=current","https://example.com/#token=a"}){
            check(e.contains(x),"same-origin rejected");passed++;
        }
        for(String x:new String[]{"https://example.com.evil/a","https://example.com:8443","http://example.com","https://evil.com","content://evil/a","file:///tmp/x","https://example.com@evil.com","https://user@example.com/a","https://example.com./a"}){
            check(!e.contains(x),"cross-origin accepted");passed++;
        }
        String url=e.bootstrap("a+b&x", "/opt/project space");
        check(url.equals("https://example.com/#token=a%2Bb%26x&workspace=%2Fopt%2Fproject+space"),"fragment token encoding");passed++;
        Exception[] transientErrors={new java.net.ConnectException(),new java.net.UnknownHostException(),new java.net.NoRouteToHostException(),new java.net.SocketTimeoutException()};
        for(Exception ex:transientErrors){
            check(ConnectionPolicy.probeRetryMillis(ex,0)==300 && ConnectionPolicy.probeRetryMillis(ex,1)==900,"probe backoff");passed++;
            check(ConnectionPolicy.probeRetryMillis(ex,2)<0,"probe budget");passed++;
        }
        for(Exception ex:new Exception[]{new javax.net.ssl.SSLHandshakeException("certificate"),new java.io.IOException("denied"),new java.net.ProtocolException("incompatible")}){
            check(ConnectionPolicy.probeRetryMillis(ex,0)<0,"non-transport retry");passed++;
        }
        System.out.println("ANDROID_ENDPOINT_TEST_OK "+passed);
    }
    static void check(boolean yes,String text){if(!yes)throw new AssertionError(text);}
}
