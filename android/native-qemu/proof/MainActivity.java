package qemu.test;
import android.app.Activity;
import android.os.Bundle;
import android.widget.TextView;
import java.io.*;
import java.util.*;
import java.util.concurrent.TimeUnit;
public class MainActivity extends Activity {
  File log;
  void record(String s) throws IOException {
    try(FileOutputStream out=new FileOutputStream(log,true)) {out.write((s+"\n").getBytes("UTF-8"));}
    android.util.Log.i("QEMUPROOF",s);
  }
  File asset(String name) throws IOException{
    File dest=new File(getFilesDir(),name);
    dest.getParentFile().mkdirs();
    try(InputStream in=getAssets().open(name);FileOutputStream out=new FileOutputStream(dest)){
      byte[] buf=new byte[32768];int n;
      while((n=in.read(buf))!=-1)out.write(buf,0,n);
    }
    return dest;
  }
  void cmd(int timeout,String... args) throws Exception {
    File path=new File(getApplicationInfo().nativeLibraryDir,args[0]);
    args[0]=path.getAbsolutePath();
    ProcessBuilder pb=new ProcessBuilder(args);
    pb.environment().put("LD_LIBRARY_PATH",getApplicationInfo().nativeLibraryDir);
    pb.environment().put("HOME",getFilesDir().getAbsolutePath());
    pb.environment().put("TMPDIR",getCacheDir().getAbsolutePath());
    pb.redirectErrorStream(true);
    pb.directory(getFilesDir());
    record("RUN "+Arrays.toString(args));
    record("executable="+path.canExecute()+" writable="+path.canWrite());
    Process p=pb.start();
    Thread reader=new Thread(()->{
      try(BufferedReader r=new BufferedReader(new InputStreamReader(p.getInputStream()))) {
        for(String line;(line=r.readLine())!=null;)record(line);
      }catch(IOException e){android.util.Log.e("QEMUPROOF","reader",e);}
    });reader.start();
    boolean done=p.waitFor(timeout,TimeUnit.SECONDS);
    if(!done){record("timeout, ending test process");p.destroyForcibly();p.waitFor(10,TimeUnit.SECONDS);}
    reader.join(10000);
    record("exit="+(done?p.exitValue():-1));
  }
  @Override public void onCreate(Bundle b){
    super.onCreate(b);TextView v=new TextView(this);v.setText("Testing APK-contained native QEMU");setContentView(v);
    log=new File(getFilesDir(),"result"); log.delete();
    new Thread(()->{
      try{
        record("ABI="+Arrays.toString(android.os.Build.SUPPORTED_ABIS)+" uid="+android.os.Process.myUid()+" SDK="+getApplicationInfo().targetSdkVersion);
        cmd(30,"libaccordqemu.so","--version");
        cmd(30,"libaccordqemuimg.so","--version");
        cmd(30,"libaccordqemuimg.so","create","-f","qcow2","test.qcow2","64M");
        File kernel=asset("arm-test.elf");
        cmd(30,"libaccordqemu.so","-accel","tcg,split-wx=on","-machine","virt","-cpu","cortex-a57","-smp","1","-m","128","-display","none","-nodefaults","-serial","stdio","-monitor","none","-kernel",kernel.getAbsolutePath());
        record("DONE");
      }catch(Exception e){try{record("FAILED "+e);}catch(Exception ignored){}}
    }).start();
  }
}
