package su.accordcode.work;

import java.io.*;
import java.nio.file.*;
import java.security.*;
import java.util.*;

public final class PinnedDownloadTest {
    static int checks;
    static void ok(boolean x){checks++;if(!x)throw new AssertionError("check "+checks);}
    static void rejected(Throwing fn)throws Exception{try{fn.run();throw new AssertionError("expected rejection");}catch(IOException expected){checks++;}}
    interface Throwing {void run()throws Exception;}
    static final byte[] DATA="0123456789abcdefghij".getBytes(java.nio.charset.StandardCharsets.US_ASCII);
    static final class Response implements PinnedDownload.Reply{
        final int status;final byte[] bytes;final long length;final String range,encoding;
        Response(int s,byte[] b,long l,String r,String e){status=s;bytes=b;length=l;range=r;encoding=e;}
        public int code(){return status;}public long length(){return length;}public String range(){return range;}public String encoding(){return encoding;}
        public InputStream body(){return new ByteArrayInputStream(bytes);}public void close(){}
    }
    public static void main(String[] args)throws Exception{
        if(args.length>2&&args[0].equals("tar")){
            LinkedHashMap<String,File> source=new LinkedHashMap<>();for(int i=2;i<args.length;i++){File file=new File(args[i]);source.put(file.getName(),file);}
            PackageTar.create(new File(args[1]),source,(a,b)->{});return;
        }
        File dir=new File(args[0]);String hash=RuntimeFiles.hex(MessageDigest.getInstance("SHA-256").digest(DATA));
        File target=new File(dir,"pinned-artifact");File part=PinnedDownload.partial(target,hash);
        String url="https://cloud.debian.org/pinned";
        PinnedDownload.Transfer first=new PinnedDownload.Transfer((u,o)->{ok(o==0);return new Response(200,Arrays.copyOf(DATA,8),20,null,null);});
        rejected(()->first.fetch(url,target,"SHA-256",hash,DATA.length,(a,b)->{}));
        ok(!target.exists()&&part.length()==8);
        PinnedDownload.Transfer resume=new PinnedDownload.Transfer((u,o)->{ok(o==8);return new Response(206,Arrays.copyOfRange(DATA,8,DATA.length),12,"bytes 8-19/20",null);});
        resume.fetch(url,target,"SHA-256",hash,DATA.length,(a,b)->{});
        ok(Arrays.equals(Files.readAllBytes(target.toPath()),DATA)&&!part.exists());
        new PinnedDownload.Transfer((u,o)->{throw new AssertionError("downloaded verified file again");}).fetch(url,target,"SHA-256",hash,20,(a,b)->{});
        ok(target.delete());Files.write(part.toPath(),Arrays.copyOf(DATA,5));
        PinnedDownload.Transfer badRange=new PinnedDownload.Transfer((u,o)->new Response(206,DATA,20,"bytes 0-19/20",null));
        rejected(()->badRange.fetch(url,target,"SHA-256",hash,20,(a,b)->{}));ok(part.length()==5&&!target.exists());
        new PinnedDownload.Transfer((u,o)->{ok(o==5);return new Response(200,DATA,20,null,"identity");}).fetch(url,target,"SHA-256",hash,20,(a,b)->{});
        ok(Arrays.equals(Files.readAllBytes(target.toPath()),DATA)&&!part.exists());
        target.delete();Files.write(part.toPath(),DATA);
        new PinnedDownload.Transfer((u,o)->{throw new AssertionError("re-downloaded completed partial");}).fetch(url,target,"SHA-256",hash,20,(a,b)->{});
        ok(target.exists()&&!part.exists());target.delete();
        byte[] altered=DATA.clone();altered[0]=1;
        rejected(()->new PinnedDownload.Transfer((u,o)->new Response(200,altered,20,null,null)).fetch(url,target,"SHA-256",hash,20,(a,b)->{}));
        ok(!target.exists()&&!part.exists());
        PinnedDownload.Transfer cancel=new PinnedDownload.Transfer((u,o)->new Response(200,DATA,20,null,null));
        rejected(()->cancel.fetch(url,target,"SHA-256",hash,20,(a,b)->{if(a==20)cancel.cancel();}));
        ok(part.exists()&&!target.exists());
        rejected(()->PinnedDownload.responseOffset(new Response(206,DATA,20,"bytes 5-19/21",null),5,20));
        rejected(()->PinnedDownload.responseOffset(new Response(200,DATA,20,null,"gzip"),0,20));
        rejected(()->PinnedDownload.responseOffset(new Response(200,DATA,19,null,null),0,20));
        LinkedHashMap<String,File> pkgs=new LinkedHashMap<>();pkgs.put("abc_1_arm64.deb",part);
        File tar=new File(dir,"debian-packages.tar");PackageTar.create(tar,pkgs,(a,b)->{});
        try(RandomAccessFile f=new RandomAccessFile(tar,"r")){
            byte[] header=new byte[512];f.readFully(header);ok(RuntimeFiles.field(header,0,100).equals("abc_1_arm64.deb"));
            ok(RuntimeFiles.field(header,257,6).equals("ustar"));long sum=Long.parseLong(RuntimeFiles.field(header,148,8),8);Arrays.fill(header,148,156,(byte)' ');
            long actual=0;for(byte n:header)actual+=n&255;ok(sum==actual);
            byte[] body=new byte[20];f.readFully(body);ok(Arrays.equals(body,DATA));
        }
        pkgs.put("../bad.deb",part);rejected(()->PackageTar.create(tar,pkgs,(a,b)->{}));
        System.out.println("PINNED_DOWNLOAD_TEST_OK "+checks);
    }
}
