package su.accordcode.work;

import java.io.*;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicInteger;
import org.json.JSONObject;

public final class PollingInputTest {
    private static int checks;
    static void ok(boolean b){checks++;if(!b)throw new AssertionError("check "+checks);}
    static void rejectIO(InputStream in)throws Exception{
        try{in.read();throw new AssertionError("expected I/O failure");}
        catch(SocketTimeoutException e){throw new AssertionError("real I/O failure swallowed as idle timeout",e);}
        catch(IOException e){checks++;}
    }
    public static void main(String[] args)throws Exception{
        byte[] contents="{\"version\":1,\"status\":\"ready\"}\n{\"version\":1,\"status\":\"progress\",\"phase\":\"installing-packages\",\"done\":15,\"total\":100}\n".getBytes(StandardCharsets.UTF_8);
        AtomicInteger reads=new AtomicInteger(),polls=new AtomicInteger();
        InputStream bytes=new InputStream(){int at;public int read(){reads.incrementAndGet();return at==contents.length?-1:contents[at++]&255;}};
        // Two complete idle poll intervals, then a pause in the middle of a
        // line. The underlying recv-style read must never be called during idle.
        PollingInputStream poll=new PollingInputStream(bytes,()->{int n=polls.incrementAndGet();return n!=1&&n!=2&&n!=8;});
        GuestProtocol.Reader reader=new GuestProtocol.Reader();
        ok(reader.next(poll)==null&&reads.get()==0);ok(reader.next(poll)==null&&reads.get()==0);
        ok(reader.next(poll)==null&&reads.get()==5);
        JSONObject ready=reader.next(poll);ok("ready".equals(ready.optString("status")));
        JSONObject progress=reader.next(poll);ok(GuestProtocol.progress(progress)==15);
        // HUP/readable EOF must be reported as channel closure, not as idle.
        try{reader.next(poll);throw new AssertionError("EOF swallowed");}catch(EOFException expected){checks++;}
        // Distinguish a real IOException (including native Android errno-like
        // arbitrary messages) from explicit readiness timeout.
        rejectIO(new PollingInputStream(new InputStream(){public int read()throws IOException{throw new IOException("Try again");}},()->true));
        rejectIO(new PollingInputStream(new InputStream(){public int read(){throw new AssertionError("read after invalid descriptor");}},()->{throw new IOException("descriptor invalid");}));
        try{new PollingInputStream(bytes,()->false).read();throw new AssertionError("idle accepted");}catch(SocketTimeoutException expected){checks++;}
        // Stop/cancellation can be observed between bounded readiness checks
        // without relying on an Android native read timeout.
        AtomicInteger cancelledPolls=new AtomicInteger();
        PollingInputStream cancel=new PollingInputStream(new InputStream(){public int read(){throw new AssertionError("cancelled read");}},()->{if(cancelledPolls.incrementAndGet()==1)return false;throw new InterruptedIOException("stop");});
        ok(new GuestProtocol.Reader().next(cancel)==null);rejectIO(cancel);
        String error=LinuxFailure.safe(LinuxFailure.Stage.WAIT_GUEST,new IOException("private path /data/user/0/token=secret"));
        ok(error.contains("GUEST_WAIT")&&error.contains("communication interrupted")&&!error.contains("token")&&!error.contains("/data/"));
        String seed=LinuxFailure.safe(LinuxFailure.Stage.VERIFY_SEED,new FileNotFoundException("secret/path"));ok(seed.contains("SEED_VERIFY")&&!seed.contains("secret"));
        String guest=LinuxFailure.safe(LinuxFailure.Stage.WAIT_ENGINE,GuestProtocol.failure(new JSONObject().put("code","keyring")));ok(guest.contains("keyring failed")&&guest.contains("ENGINE_WAIT"));
        System.out.println("POLLING_INPUT_TEST_OK "+checks);
    }
}
