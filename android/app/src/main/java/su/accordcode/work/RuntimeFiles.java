package su.accordcode.work;

import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.*;
import java.util.zip.GZIPInputStream;

final class RuntimeFiles {
    static final String DEBIAN="https://cloud.debian.org/images/cloud/trixie/latest/";
    static final String IMAGE="debian-13-genericcloud-arm64.qcow2";
    static final String RELEASE="https://github.com/erskrayy/accordcode/releases/download/1.0.1/";
    static final String MANIFEST="AccordCode-1.0.1-SHA256SUMS.txt";
    static final String ENGINE="AccordCode-Linux-ARM64-0.1.6.tar.gz";
    interface Progress {void report(long bytes,long total) throws IOException;}
    static String hex(byte[] bytes){StringBuilder b=new StringBuilder();for(byte n:bytes)b.append(String.format(Locale.ROOT,"%02x",n&255));return b.toString();}
    static String digest(File f,String algorithm) throws Exception {
        MessageDigest md=MessageDigest.getInstance(algorithm);
        try(InputStream in=new FileInputStream(f)){byte[] b=new byte[65536];for(int n;(n=in.read(b))!=-1;)md.update(b,0,n);}
        return hex(md.digest());
    }
    static String checksum(String manifest,String file,int width) throws IOException{
        String result=null;
        for(String line:manifest.split("\n")){
            String[] fields=line.trim().split("\\s+",2);
            if(fields.length==2&&fields[1].replaceFirst("^\\*","").equals(file)&&fields[0].matches("[a-f0-9]{"+width+"}")){
                if(result!=null)throw new IOException("Ambiguous artifact checksum.");result=fields[0];
            }
        }
        if(result==null)throw new IOException("Missing trusted artifact checksum.");return result;
    }
    static HttpURLConnection connect(String address) throws IOException {return connect(address,false);}
    static HttpURLConnection connect(String address,boolean pinnedManifest) throws IOException {
        URL url = new URL(address);String origin=url.getHost();
        for(int redirects=0;redirects<8;redirects++){
            if(!"https".equals(url.getProtocol())||url.getUserInfo()!=null)throw new IOException("Download must use HTTPS.");
            if(pinnedManifest){
                String host=url.getHost();
                if(origin.equals("cloud.debian.org")&&!host.equals("cloud.debian.org"))throw new IOException("Untrusted Debian manifest redirect.");
                if(origin.equals("github.com")&&!Arrays.asList("github.com","release-assets.githubusercontent.com","objects.githubusercontent.com").contains(host))throw new IOException("Untrusted release manifest redirect.");
            }
            // Public release artifacts carry no API key; honor the Android network
            // proxy while retaining HTTPS certificate and checksum verification.
            HttpURLConnection c=(HttpURLConnection)url.openConnection();c.setInstanceFollowRedirects(false);
            c.setConnectTimeout(30000);c.setReadTimeout(30000);c.setUseCaches(false);
            int status;
            try{status=c.getResponseCode();}catch(IOException e){c.disconnect();throw e;}
            if(status==200)return c;
            String location=c.getHeaderField("Location");c.disconnect();
            if(status<300||status>399||location==null)throw new IOException("Download returned HTTP "+status+".");
            url=new URL(url,location);
        }
        throw new IOException("Too many download redirects.");
    }
    static String manifest(String url) throws IOException {
        HttpURLConnection c=connect(url,true);
        try(InputStream in=c.getInputStream()){ByteArrayOutputStream out=new ByteArrayOutputStream();byte[] b=new byte[4096];
            for(int n;(n=in.read(b))!=-1;){if(out.size()+n>262144)throw new IOException("Checksum manifest too large.");out.write(b,0,n);}
            return new String(out.toByteArray(),StandardCharsets.US_ASCII);
        }finally{c.disconnect();}
    }
    static void download(String url,File target,String algorithm,String expected,long max,Progress progress) throws Exception{
        if(target.isFile()&&digest(target,algorithm).equals(expected))return;
        File part=new File(target.getPath()+".partial");
        HttpURLConnection c=connect(url);long len=c.getContentLengthLong();
        if(len>max){c.disconnect();throw new IOException("Download exceeds expected size.");}
        try{
            MessageDigest md=MessageDigest.getInstance(algorithm);
            try(InputStream in=c.getInputStream();FileOutputStream out=new FileOutputStream(part)){
                long received=0;byte[] b=new byte[65536];
                for(int n;(n=in.read(b))!=-1;){received+=n;if(received>max)throw new IOException("Download exceeds size limit.");md.update(b,0,n);out.write(b,0,n);progress.report(received,len);}
                if(len>=0&&received!=len)throw new IOException("Download was incomplete.");
                if(!hex(md.digest()).equals(expected))throw new IOException("Download checksum mismatch.");
                out.getFD().sync();
            }
            replace(part,target);
        }finally{c.disconnect();if(part.exists())part.delete();}
    }
    static void replace(File a,File b) throws IOException{Files.move(a.toPath(),b.toPath(),StandardCopyOption.ATOMIC_MOVE,StandardCopyOption.REPLACE_EXISTING);}
    static void readFully(InputStream in,byte[] b,int len)throws IOException{int off=0;while(off<len){int n=in.read(b,off,len-off);if(n<0)throw new EOFException();off+=n;}}
    static String field(byte[] b,int pos,int len){int end=pos;while(end<pos+len&&b[end]!=0)end++;return new String(b,pos,end-pos,StandardCharsets.US_ASCII).trim();}
    static void extractEngine(File archive,File target) throws Exception{
        File part=new File(target.getPath()+".partial");boolean found=false;
        try(InputStream in=new GZIPInputStream(new FileInputStream(archive))){
            long total=0;byte[] h=new byte[512],b=new byte[32768];
            for(int entries=0;;entries++){
                if(entries>100)throw new IOException("Too many runtime archive entries.");readFully(in,h,512);
                if(h[0]==0)break;
                String name=field(h,0,100);if(!field(h,345,155).isEmpty())name=field(h,345,155)+"/"+name;
                long size=Long.parseLong(field(h,124,12),8);total+=size;
                if(size<0||total>64*1024*1024L)throw new IOException("Runtime archive too large.");
                boolean match=name.equals("linux-runtime/accordcode-linux-aarch64");
                if(match&&(found||!(h[156]==0||h[156]=='0')))throw new IOException("Unexpected runtime binary.");
                if(match){found=true;try(FileOutputStream out=new FileOutputStream(part)){long left=size;while(left>0){int n=(int)Math.min(left,b.length);readFully(in,b,n);out.write(b,0,n);left-=n;}out.getFD().sync();}}
                else{long left=size;while(left>0){int n=(int)Math.min(left,b.length);readFully(in,b,n);left-=n;}}
                int pad=(int)((512-size%512)%512);readFully(in,b,pad);
            }
            if(!found)throw new IOException("Release runtime binary not found.");
            replace(part,target);
        }finally{if(part.exists())part.delete();}
    }
}
