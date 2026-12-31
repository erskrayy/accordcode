package su.accordcode.work;

import android.content.Context;
import android.graphics.Color;
import android.os.Handler;
import android.os.Looper;
import android.util.Base64;
import android.view.ViewGroup;
import android.webkit.*;
import java.io.ByteArrayInputStream;
import java.util.Collections;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import org.json.JSONArray;
import org.json.JSONObject;

/** A dedicated offline xterm WebView; it never loads a remote page or exposes credentials to JS. */
final class HarnessTerminal {
    interface Sink {void status(String text,boolean error);}
    private static final String ASSET="file:///android_asset/terminal/";
    private final Handler ui=new Handler(Looper.getMainLooper());
    private final ExecutorService polling=Executors.newSingleThreadExecutor();
    private final ThreadPoolExecutor input=new ThreadPoolExecutor(1,1,0,TimeUnit.MILLISECONDS,new ArrayBlockingQueue<>(128));
    private final HarnessApi api;
    private final String client,action;
    private final Sink sink;
    private final boolean light;
    private WebView web;
    private volatile String session;
    private volatile boolean closed;
    private volatile boolean exited;
    private int rows=24,cols=80;
    private boolean starting;
    HarnessTerminal(Context context,Endpoint endpoint,String token,String client,String action,boolean light,Sink sink){
        this.api=new HarnessApi(endpoint,token);this.client=HarnessPolicy.client(client);this.action=HarnessPolicy.action(action);this.light=light;this.sink=sink;
        web=new WebView(context);web.setBackgroundColor(light?Color.rgb(249,249,255):Color.rgb(20,23,29));
        WebSettings settings=web.getSettings();settings.setJavaScriptEnabled(true);settings.setAllowFileAccess(false);settings.setAllowContentAccess(false);
        settings.setAllowFileAccessFromFileURLs(false);settings.setAllowUniversalAccessFromFileURLs(false);settings.setBlockNetworkLoads(true);
        settings.setDomStorageEnabled(false);settings.setJavaScriptCanOpenWindowsAutomatically(false);settings.setSupportMultipleWindows(false);
        settings.setGeolocationEnabled(false);settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        web.addJavascriptInterface(new Bridge(),"NativeTerminal");
        web.setWebChromeClient(new WebChromeClient(){
            @Override public void onPermissionRequest(PermissionRequest req){req.deny();}
        });
        web.setWebViewClient(new WebViewClient(){
            @Override public boolean shouldOverrideUrlLoading(WebView v,WebResourceRequest req){return true;}
            @Override public WebResourceResponse shouldInterceptRequest(WebView v,WebResourceRequest req){
                String path=req.getUrl().toString();
                if(path.equals(ASSET+"index.html")||path.equals(ASSET+"terminal.js")||path.equals(ASSET+"terminal.css")||path.equals(ASSET+"xterm.js")||path.equals(ASSET+"xterm.css")||path.equals(ASSET+"addon-fit.js"))return null;
                return new WebResourceResponse("text/plain","UTF-8",403,"Blocked",Collections.emptyMap(),new ByteArrayInputStream(new byte[0]));
            }
            @Override public void onPageFinished(WebView v,String url){
                if(v==web&&!closed&&url.equals(ASSET+"index.html")){
                    v.evaluateJavascript("(function(){if(!window.AccordTerminal)return false;window.AccordTerminal.start("+light+");return true})()",value->{
                        if("true".equals(value))ui.postDelayed(()->start(),300);
                        else fail("Terminal could not initialize its local renderer.");
                    });
                }
            }
            @Override public void onReceivedError(WebView v,WebResourceRequest req,WebResourceError error){
                if(v==web&&req.isForMainFrame())fail("Terminal could not load its local renderer.");
            }
            @Override public void onReceivedSslError(WebView v,SslErrorHandler handler,android.net.http.SslError error){handler.cancel();}
            @Override public boolean onRenderProcessGone(WebView v,RenderProcessGoneDetail detail){
                if(v==web){web=null;closeTransport();sink.status("Terminal renderer stopped. Open a new terminal.",true);}
                if(v.getParent() instanceof ViewGroup)((ViewGroup)v.getParent()).removeView(v);v.destroy();return true;
            }
        });
        web.loadUrl(ASSET+"index.html");
    }
    WebView view(){return web;}
    public final class Bridge {
        @JavascriptInterface public void send(String data){if(HarnessPolicy.base64(data))sendFrame(data);}
        @JavascriptInterface public void resize(int r,int c){ui.post(()->resizeFrame(r,c));}
    }
    private void start(){
        if(closed||starting)return;starting=true;final int r=rows,c=cols;
        polling.execute(()->{
            try{
                String id=api.start(client,action,r,c);
                if(closed){cancel(id);return;}
                session=id;
                if(closed){cancel(id);return;}
                ui.post(()->{if(closed)return;resizeFrame(rows,cols);poll();});
            }catch(Exception ignored){ui.post(()->fail("Unable to start the harness. Check Linux, installation and memory."));}
        });
    }
    private void poll(){
        String id=session;if(closed||exited||id==null)return;
        polling.execute(()->{
            try{
                JSONObject result=api.poll(id);JSONArray frames=result.optJSONArray("frames");
                boolean end=result.optBoolean("closed");
                ui.post(()->{
                    if(closed||web==null)return;
                    if(frames!=null)for(int i=0;i<frames.length();i++){
                        JSONObject frame=frames.optJSONObject(i);if(frame==null)continue;
                        switch(frame.optString("type")){
                            case "ready":sink.status(HarnessPolicy.name(client)+" · "+action,false);break;
                            case "output":String data=frame.optString("data");if(HarnessPolicy.base64(data))web.evaluateJavascript("window.AccordTerminal.write("+JSONObject.quote(data)+")",null);break;
                            case "exit":exited=true;session=null;sink.status("Terminal exited · "+frame.optInt("code",-1),frame.optInt("code",-1)!=0);break;
                            default:break;
                        }
                    }
                    if(end&&!exited){exited=true;session=null;sink.status("Terminal closed.",false);}
                    if(!exited)ui.postDelayed(this::poll,200);
                });
            }catch(Exception ignored){ui.post(()->fail("Terminal disconnected. Reopen it to continue."));}
        });
    }
    private void fail(String message){if(closed)return;sink.status(message,true);closeTransport();}
    private void resizeFrame(int r,int c){
        rows=HarnessPolicy.rows(r);cols=HarnessPolicy.columns(c);
        try{submit(new JSONObject().put("type","resize").put("rows",rows).put("cols",cols));}catch(Exception ignored){}
    }
    private void sendFrame(String data){
        if(!HarnessPolicy.base64(data))return;
        try{submit(new JSONObject().put("type","input").put("data",data));}catch(Exception ignored){}
    }
    void sendKey(String sequence){sendFrame(Base64.encodeToString(sequence.getBytes(java.nio.charset.StandardCharsets.UTF_8),Base64.NO_WRAP));focus();}
    void focus(){if(web!=null&&!closed)web.evaluateJavascript("window.AccordTerminal.focus()",null);}
    void selectOutput(){if(web!=null)web.evaluateJavascript("window.AccordTerminal.selectOutput()",null);}
    void copySelection(Context context){
        if(web==null)return;
        web.evaluateJavascript("window.AccordTerminal.selection()",value->{
            try{
                String selected=new JSONArray("["+value+"]").optString(0);
                if(!selected.isEmpty()&&selected.length()<=100000){
                    android.content.ClipboardManager clipboard=(android.content.ClipboardManager)context.getSystemService(Context.CLIPBOARD_SERVICE);
                    android.content.ClipData clip=android.content.ClipData.newPlainText("Terminal selection",selected);
                    if(android.os.Build.VERSION.SDK_INT>=33){android.os.PersistableBundle extras=new android.os.PersistableBundle();extras.putBoolean("android.content.extra.IS_SENSITIVE",true);clip.getDescription().setExtras(extras);}
                    clipboard.setPrimaryClip(clip);
                }
            }catch(Exception ignored){}
        });
    }
    private void submit(JSONObject packet){
        String id=session;if(id==null||closed||exited)return;
        try{input.execute(()->{if(closed||exited||!id.equals(session))return;try{api.input(id,packet);}catch(Exception ignored){ui.post(()->fail("Terminal input disconnected."));}});}
        catch(java.util.concurrent.RejectedExecutionException rejected){ui.post(()->fail("Terminal input queue is full."));}
    }
    private void cancel(String id){
        try{api.cancel(id);}catch(Exception ignored){}
    }
    private void closeTransport(){
        if(closed)return;closed=true;ui.removeCallbacksAndMessages(null);String id=session;session=null;
        input.getQueue().clear();
        if(id!=null)try{input.execute(()->cancel(id));}catch(Exception ignored){}
        input.shutdown();polling.shutdown();
    }
    void close(){
        closeTransport();
        if(web!=null){WebView old=web;web=null;old.removeJavascriptInterface("NativeTerminal");if(old.getParent() instanceof ViewGroup)((ViewGroup)old.getParent()).removeView(old);old.destroy();}
    }
    boolean running(){return !closed&&!exited;}
}
