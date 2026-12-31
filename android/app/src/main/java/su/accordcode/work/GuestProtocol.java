package su.accordcode.work;

import java.io.*;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

/** Bounded status-only guest protocol. Never render untrusted free-form text. */
final class GuestProtocol {
    static final int MAX_LINE=1024, MAX_MESSAGES=100000;
    static final long SETUP_LIMIT_MS=90L*60*1000, SILENCE_LIMIT_MS=15L*60*1000;
    static final class Reader {
        private final ByteArrayOutputStream pending=new ByteArrayOutputStream();
        private int count;
        JSONObject next(InputStream in)throws Exception{
            long began=System.nanoTime();
            for(;;){
                if(System.nanoTime()-began>1000000000L)return null;
                final int n;
                try{n=in.read();}catch(SocketTimeoutException e){return null;}
                if(n<0)throw new EOFException("Guest bootstrap channel closed.");
                if(n=='\n'){
                    if(++count>MAX_MESSAGES)throw new IOException("Guest protocol message limit exceeded.");
                    byte[] bytes=pending.toByteArray();pending.reset();
                    if(bytes.length==0)continue;
                    JSONObject m=new JSONObject(new String(bytes,StandardCharsets.UTF_8));
                    if(m.optInt("version")!=1)throw new IOException("Guest protocol version mismatch.");
                    return m;
                }
                if(pending.size()>=MAX_LINE)throw new IOException("Guest protocol line too large.");
                pending.write(n);
            }
        }
    }
    static String phase(JSONObject m)throws IOException{
        String name=m.optString("phase");
        switch(name){
            case "boot":return "Debian guest starting";
            case "mount-seed":return "Mounting verified Linux seed";
            case "verifying-packages":return "Verifying Linux packages";
            case "installing-packages":return "Installing Linux packages offline";
            case "configuring-engine":return "Configuring AccordCode and Linux sandbox";
            case "starting-keyring":return "Starting secure keyring";
            case "starting-engine":return "Starting AccordCode engine";
            case "upgrading-engine":return "Updating AccordCode engine in place";
            case "engine-upgrade-ready":return "Verified engine update · starting secure runtime";
            default:throw new IOException("Guest protocol returned an unknown progress phase.");
        }
    }
    static int progress(JSONObject m)throws IOException{
        if(!m.has("done")&&!m.has("total"))return -1;
        // The approved protocol supports actual counts or percentages only.
        Object done=m.opt("done"),total=m.opt("total");
        if(!(done instanceof Integer||done instanceof Long)||!(total instanceof Integer||total instanceof Long))throw new IOException("Invalid guest progress.");
        long d=((Number)done).longValue(),t=((Number)total).longValue();
        if(t<=0||t>10000||d<0||d>t||("installing-packages".equals(m.optString("phase"))&&t!=100))throw new IOException("Invalid guest progress.");
        return (int)(d*100/t);
    }
    static String description(JSONObject m)throws IOException{
        String text=phase(m);
        int p=progress(m);
        if(p>=0){
            if("verifying-packages".equals(m.optString("phase")))return text+" · "+m.optLong("done")+"/"+m.optLong("total");
            return text+" · "+p+"%";
        }
        return text;
    }
    static IOException failure(JSONObject m){
        String detail;
        switch(m.optString("code")){
            case "port":detail="the private guest bootstrap port is missing or has incorrect permissions";break;
            case "seed":detail="could not mount the Linux seed";break;
            case "bundle":detail="offline package integrity check failed";break;
            case "packages":detail="offline package installation failed";break;
            case "configure":detail="guest configuration failed";break;
            case "sandbox":detail="Linux sandbox self-check failed";break;
            case "keyring":detail="secure guest keyring failed";break;
            case "engine":detail="AccordCode engine failed to start";break;
            case "upgrade":detail="engine update failed; previous engine rollback attempted";break;
            case "protocol":detail="guest bootstrap protocol rejected the request";break;
            default:detail="guest setup reported a failure";break;
        }
        return new IOException("Linux failed: "+detail+". Existing disk preserved; stop and retry Repair bootstrap.");
    }
    static String elapsed(long ms){long s=Math.max(0,ms/1000);return (s/60)+"m "+String.format(java.util.Locale.ROOT,"%02d",s%60)+"s";}
}
