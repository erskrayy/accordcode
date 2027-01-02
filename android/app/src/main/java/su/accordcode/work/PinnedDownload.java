package su.accordcode.work;

import java.io.*;
import java.net.*;
import java.security.MessageDigest;
import java.util.regex.*;

/** Downloads only a size+digest pinned artifact. Interrupted transfers retain a
 * private prefix; the entire result is hashed before it becomes a usable file. */
final class PinnedDownload {
    interface Reply extends Closeable {
        int code(); long length(); String range(); String encoding(); InputStream body() throws IOException;
    }
    interface Source {Reply open(String url,long offset) throws IOException;}
    interface Guard {void check() throws IOException;}
    static final class Unavailable extends IOException {Unavailable(int status){super("Download returned HTTP "+status+". The pinned file is unavailable.");}}
    static final class Transfer {
        private volatile HttpURLConnection active;
        private volatile boolean cancelled;
        private final Source source;
        private final Guard guard;
        Transfer(){this(()->{});}
        Transfer(Guard guard){this.source=this::connect;this.guard=guard;}
        Transfer(Source source){this.source=source;this.guard=()->{};}
        void cancel(){cancelled=true;HttpURLConnection conn=active;if(conn!=null)conn.disconnect();}
        private void check()throws IOException{if(cancelled||Thread.currentThread().isInterrupted())throw new IOException("Linux setup cancelled.");guard.check();}
        private Reply connect(String address,long offset)throws IOException{
            URL url=new URL(address);
            for(int redirects=0;redirects<8;redirects++){
                check();
                if(!"https".equals(url.getProtocol())||url.getUserInfo()!=null)throw new IOException("Download must use HTTPS.");
                HttpURLConnection c=(HttpURLConnection)url.openConnection();
                c.setConnectTimeout(20000);c.setReadTimeout(15000);c.setUseCaches(false);c.setInstanceFollowRedirects(false);
                c.setRequestProperty("Accept-Encoding","identity");
                if(offset>0)c.setRequestProperty("Range","bytes="+offset+"-");
                active=c;
                int status;
                try{check();status=c.getResponseCode();}catch(IOException e){c.disconnect();active=null;throw e;}
                if(status==200||status==206){
                    final HttpURLConnection response=c;
                    return new Reply(){
                        public int code(){return status;}
                        public long length(){return response.getContentLengthLong();}
                        public String range(){return response.getHeaderField("Content-Range");}
                        public String encoding(){return response.getHeaderField("Content-Encoding");}
                        public InputStream body()throws IOException{return response.getInputStream();}
                        public void close(){response.disconnect();if(active==response)active=null;}
                    };
                }
                String next=c.getHeaderField("Location");c.disconnect();active=null;
                if(status==404||status==410)throw new Unavailable(status);
                if(status<300||status>399||next==null)throw new IOException("Download returned HTTP "+status+". Check your Internet connection and retry.");
                url=new URL(url,next);
            }
            throw new IOException("Download redirect limit exceeded.");
        }
        void fetch(String url,File target,String algorithm,String expected,long size,RuntimeFiles.Progress progress)throws Exception {
            if(size<=0||!expected.matches("[0-9a-f]{"+("SHA-512".equals(algorithm)?128:64)+"}"))throw new IOException("Download manifest invalid.");
            check();
            File part=partial(target,expected);
            if(target.isFile()){
                if(target.length()==size&&hash(target,algorithm,progress,size).equals(expected))return;
                if(!target.delete())throw new IOException("Download cache cannot be replaced.");
            }
            if(part.isFile()&&part.length()>size){if(!part.delete())throw new IOException("Download cache cannot be repaired.");}
            long offset=part.isFile()?part.length():0;
            // A process can be killed after its final write but before rename.
            if(offset==size){
                if(hash(part,algorithm,progress,size).equals(expected)){RuntimeFiles.replace(part,target);return;}
                if(!part.delete())throw new IOException("Download cache cannot be repaired.");
                offset=0;
            }
            progress.report(offset,size);check();
            try(Reply reply=source.open(url,offset)){
                long accepted=responseOffset(reply,offset,size);
                check();
                long received=accepted;byte[] b=new byte[128*1024];
                try(InputStream in=reply.body();FileOutputStream out=new FileOutputStream(part,accepted>0)){
                    progress.report(received,size);
                    for(int n;(n=in.read(b))!=-1;){
                        check();received+=n;if(received>size)throw new IOException("Download exceeds pinned artifact size.");
                        out.write(b,0,n);progress.report(received,size);
                    }
                    out.getFD().sync();check();
                    if(received!=size)throw new IOException("Download incomplete; retry to resume.");
                }
            }
            check();
            if(!hash(part,algorithm,progress,size).equals(expected)){
                part.delete();throw new IOException("Download checksum mismatch. Invalid cached data was discarded; retry.");
            }
            check();RuntimeFiles.replace(part,target);
        }
        private String hash(File f,String algorithm,RuntimeFiles.Progress progress,long total)throws Exception{
            MessageDigest md=MessageDigest.getInstance(algorithm);
            try(InputStream in=new FileInputStream(f)){byte[] b=new byte[128*1024];for(int n;(n=in.read(b))!=-1;){check();md.update(b,0,n);}}
            check();return RuntimeFiles.hex(md.digest());
        }
    }
    static File partial(File target,String expected){return new File(target.getPath()+".partial-"+expected.substring(0,16));}
    static long responseOffset(Reply response,long offset,long total)throws IOException{
        String encoding=response.encoding();
        if(encoding!=null&&!encoding.equalsIgnoreCase("identity"))throw new IOException("Download server returned unexpected encoding.");
        long start;
        if(response.code()==200){
            if(response.range()!=null)throw new IOException("Download server returned an unexpected Content-Range.");
            start=0; // Server ignored Range; atomically restart the partial file.
        }else if(response.code()==206&&offset>0){
            Matcher m=Pattern.compile("bytes ([0-9]+)-([0-9]+)/([0-9]+)").matcher(response.range()==null?"":response.range());
            if(!m.matches())throw new IOException("Download server returned invalid Content-Range.");
            try{
                if(Long.parseLong(m.group(1))!=offset||Long.parseLong(m.group(2))!=total-1||Long.parseLong(m.group(3))!=total)
                    throw new IOException("Download server returned invalid resumed range.");
            }catch(NumberFormatException e){throw new IOException("Download server returned invalid resumed range.");}
            start=offset;
        }else throw new IOException("Download server returned invalid range response.");
        if(response.length()>=0&&response.length()!=total-start)throw new IOException("Download server returned unexpected artifact size.");
        return start;
    }
}
