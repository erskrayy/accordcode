package su.accordcode.work;
import java.io.*;
import java.nio.channels.FileChannel;
import java.nio.file.*;
import java.util.concurrent.atomic.AtomicInteger;
public final class HarnessJobsTest {
    static int checks;
    static final String A="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    static final String B="bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    static void ok(boolean b){if(!b)throw new AssertionError("Harness job #"+checks);checks++;}
    static HarnessJobs open(Path dir){return new HarnessJobs(dir.toFile(),d->{
        try(FileChannel fd=FileChannel.open(d.toPath(),StandardOpenOption.READ)){fd.force(true);}
    });}
    public static void main(String[] args)throws Exception{
        Path dir=Files.createTempDirectory(Paths.get(args[0]),"journal-");
        HarnessJobs jobs=open(dir);jobs.reset(null);ok(!jobs.available(null));jobs.reset("unverified");ok(!jobs.available("unverified"));
        jobs.reset(A);ok(jobs.available(A));ok(!jobs.available(B));ok(jobs.reserve(B,"codex","install")==null);
        HarnessJobs.Entry a=jobs.reserve(A,"codex","install");ok(a!=null);ok(jobs.starting(A,"codex"));
        ok(jobs.reserve(A,"codex","update")==null);ok(!jobs.remember(B,a,"11111111111111111111111111111111"));
        jobs.uncertain(A,a);ok(!jobs.starting(A,"codex"));ok(jobs.uncertain(A,"codex"));
        ok(!jobs.acknowledge(A,a,"not_installed"));ok(!jobs.acknowledge(A,a,"managed"));
        jobs.reset(null);ok(!jobs.available(A));jobs.reset(A);ok(jobs.uncertain(A,"codex"));
        jobs.reset(B);ok(jobs.prior(B,a));ok(!jobs.acknowledge(B,a,"unknown"));ok(jobs.reserve(B,"codex","install")==null);
        ok(jobs.acknowledge(B,a,"managed"));ok(!jobs.acknowledge(B,a,"managed"));
        HarnessJobs.Entry b=jobs.reserve(B,"codex","update");ok(b!=null);ok(jobs.remember(B,b,"22222222222222222222222222222222"));
        ok("22222222222222222222222222222222".equals(jobs.get(B,"codex")));ok(!jobs.terminal(A,"codex","22222222222222222222222222222222",false));ok(!jobs.terminal(B,"codex","other",false));
        HarnessJobs restored=open(dir);restored.reset(B);ok("22222222222222222222222222222222".equals(restored.get(B,"codex")));ok(restored.terminal(B,"codex","22222222222222222222222222222222",true));
        ok(restored.uncertain(B,"codex"));ok(restored.reserve(B,"codex","update")==null);
        restored.reset(A);ok(restored.get(A,"codex")==null);ok(!restored.acknowledge(A,a,"managed"));
        ok(restored.acknowledge(A,restored.pending(A,"codex"),"managed"));
        AtomicInteger posts=new AtomicInteger();restored.submit(A,"codex","update",()->false,()->{posts.incrementAndGet();return "unused";});ok(posts.get()==0);
        restored.submit(A,"codex","update",()->true,()->{posts.incrementAndGet();return "33333333333333333333333333333333";});
        restored.submit(A,"codex","update",()->true,()->{posts.incrementAndGet();return "duplicate";});
        ok(posts.get()==1);ok(restored.terminal(A,"codex","33333333333333333333333333333333",false));ok(restored.pending(A,"codex")==null);
        byte[] raw=Files.readAllBytes(dir.resolve("harness-installs-v1"));ok(!new String(raw,"US-ASCII").contains(A));
        Files.write(dir.resolve("harness-installs-v1"),new byte[]{0});restored.reset(A);ok(!restored.available(A));
        restored.submit(A,"codex","update",()->true,()->{posts.incrementAndGet();return "bad";});ok(posts.get()==1);
        ok(Files.size(dir.resolve("harness-installs-v1"))==1);
        Path failDir=Files.createTempDirectory(Paths.get(args[0]),"sync-");open(failDir).reset(A);
        HarnessJobs io=new HarnessJobs(failDir.toFile(),d->{throw new IOException();});io.reset(A);ok(io.available(A));
        io.submit(A,"codex","install",()->true,()->{posts.incrementAndGet();return "bad";});ok(posts.get()==1);ok(!io.available(A));
        // Even a malformed acknowledged ID cannot be persisted as arbitrary secret text.
        Path malformed=Files.createTempDirectory(Paths.get(args[0]),"reply-");HarnessJobs bad=open(malformed);bad.reset(A);
        bad.submit(A,"codex","install",()->true,()->"nonsecret-fixture-but-not-a-valid-id");
        ok(bad.uncertain(A,"codex"));ok(!new String(Files.readAllBytes(malformed.resolve("harness-installs-v1")),"US-ASCII").contains("fixture"));
        Files.delete(malformed.resolve("harness-installs-v1"));bad.reset(A);ok(!bad.available(A));ok(bad.reserve(A,"codex","install")==null);
        System.out.println("ANDROID_HARNESS_JOBS_TEST_OK "+checks);
    }
}
