package qa.accordcode.android;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.*;
import android.content.*;
import android.content.pm.ActivityInfo;
import android.content.res.Configuration;
import android.graphics.Rect;
import android.os.*;
import android.provider.Settings;
import android.view.*;
import android.view.accessibility.*;
import android.widget.*;
import java.lang.reflect.*;
import java.util.*;
import java.util.concurrent.*;
import org.json.*;

/** Framework instrumentation, no third-party runner, debug hooks or production edits. */
public final class HostRunner extends Instrumentation {
    static final String PKG="su.accordcode.agent.harnessqa", MAIN="su.accordcode.work.MainActivity";
    static final String RECORD="QA isolated workspace";
    String scenario;
    Bundle args; volatile Activity current;
    SharedPreferences prefs; Map<String,?> before;
    Fixture mock; Object vm; boolean injected;
    public void onCreate(Bundle b){super.onCreate(b);args=b==null?new Bundle():b;start();}
    public void callActivityOnResume(Activity a){super.callActivityOnResume(a);if(MAIN.equals(a.getClass().getName()))current=a;}
    interface Op<T>{T run()throws Exception;}
    <T>T ui(Op<T> op)throws Exception{FutureTask<T> f=new FutureTask<>(op::run);runOnMainSync(f);return f.get(5,TimeUnit.SECONDS);}
    static void req(boolean value,String msg){if(!value)throw new AssertionError(msg);}
    static void await(String msg,int seconds,Op<Boolean> op)throws Exception{
        long end=SystemClock.elapsedRealtime()+seconds*1000L;
        do{if(op.run())return;SystemClock.sleep(90);}while(SystemClock.elapsedRealtime()<end);
        throw new AssertionError("timed out: "+msg);
    }
    static Field field(Object obj,String name)throws Exception{Field f=obj.getClass().getDeclaredField(name);f.setAccessible(true);return f;}
    Object vmField(String name)throws Exception{return field(vm,name).get(vm);}
    void vmSet(String name,Object value)throws Exception{field(vm,name).set(vm,value);}
    boolean ready()throws Exception{return (boolean)vmField("ready");}
    boolean running()throws Exception{return ready()||(boolean)vmField("busy")||(boolean)vmField("stopping");}
    boolean installed()throws Exception{Method f=vm.getClass().getDeclaredMethod("installed");f.setAccessible(true);return (boolean)f.invoke(vm);}
    void jobs(String token)throws Exception{
        Object j=vmField("harnessJobs");Method f=j.getClass().getDeclaredMethod("reset",String.class);f.setAccessible(true);f.invoke(j,token);
    }
    static String val(CharSequence x){return x==null?"":x.toString();}
    AccessibilityNodeInfo find(AccessibilityNodeInfo n,String s,boolean prefix){
        if(n==null)return null;
        String t=val(n.getText()),d=val(n.getContentDescription());
        if(n.isVisibleToUser()&&(prefix?t.startsWith(s)||d.startsWith(s):t.equalsIgnoreCase(s)||d.equalsIgnoreCase(s)))return n;
        for(int i=0;i<n.getChildCount();i++){AccessibilityNodeInfo hit=find(n.getChild(i),s,prefix);if(hit!=null)return hit;}return null;
    }
    AccessibilityNodeInfo root(){AccessibilityNodeInfo n=getUiAutomation().getRootInActiveWindow();return n!=null&&PKG.equals(val(n.getPackageName()))?n:null;}
    AccessibilityNodeInfo node(String s){return find(root(),s,false);}
    void has(String s)throws Exception{await("visible "+s,12,()->node(s)!=null);}
    void click(String s)throws Exception{has(s);AccessibilityNodeInfo n=node(s);
        if(n!=null)n.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SHOW_ON_SCREEN.getId());
        n=node(s);while(n!=null&&!n.isClickable())n=n.getParent();
        req(n!=null&&n.isEnabled()&&n.performAction(AccessibilityNodeInfo.ACTION_CLICK),"cannot click "+s);
    }
    void back(){sendKeyDownUpSync(KeyEvent.KEYCODE_BACK);}
    List<AccessibilityNodeInfo> edits(AccessibilityNodeInfo n,List<AccessibilityNodeInfo> out){
        if(n==null)return out;if(n.isEditable())out.add(n);
        for(int i=0;i<n.getChildCount();i++)edits(n.getChild(i),out);return out;
    }
    AccessibilityNodeInfo edit(int i)throws Exception{
        await("editable "+i,6,()->edits(root(),new ArrayList<>()).size()>i);
        return edits(root(),new ArrayList<>()).get(i);
    }
    void type(int i,String v)throws Exception{
        AccessibilityNodeInfo n=edit(i);Bundle b=new Bundle();b.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,v);
        req(n.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT,b),"cannot set QA field "+i);
    }
    Rect rect(AccessibilityNodeInfo n){Rect r=new Rect();if(n!=null)n.getBoundsInScreen(r);return r;}
    Rect win()throws Exception{return ui(()->new Rect(current.getWindowManager().getCurrentWindowMetrics().getBounds()));}
    void inside(String s)throws Exception{Rect r=rect(node(s));req(!r.isEmpty()&&win().contains(r),s+" outside app window");}
    void launch()throws Exception{
        Intent it=new Intent(Intent.ACTION_MAIN).setClassName(PKG,MAIN).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK|Intent.FLAG_ACTIVITY_CLEAR_TASK);
        current=startActivitySync(it);has("+ Add");vm=ui(()->field(current,"vm").get(current));req(!running(),"refusing an active guest");
    }
    public void onStart(){
        super.onStart();Bundle out=new Bundle();String status="FAIL";String detail="";
        try{
            scenario=args.getString("case","");
            req("yes".equals(args.getString("disposable")),"requires explicitly disposable target");
            req(PKG.equals(getTargetContext().getPackageName()),"wrong target");
            prefs=getTargetContext().getSharedPreferences("workspaces",Context.MODE_PRIVATE);
            Map<String,?> snapshot=prefs.getAll();
            req(new JSONArray(prefs.getString("entries","[]")).length()==0,"requires empty disposable workspace records");
            before=snapshot;
            req(prefs.edit().putBoolean("daily_update_check",false).commit(),"disable network update in fixture");
            AccessibilityServiceInfo info=getUiAutomation().getServiceInfo();
            info.flags|=AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS|AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
            getUiAutomation().setServiceInfo(info);
            launch();
            switch(scenario){
                case "rotation":rotation();break;
                case "split":split();break;
                case "ime":keyboard();break;
                case "restore":restore();break;
                case "reconnect":reconnect();break;
                case "duplicate-post":duplicate();break;
                case "guest-cycle":guest();break;
                default:throw new AssertionError("unknown case");
            }
            if(mock!=null)req(mock.bad.isEmpty(),"fixture failure "+mock.bad);
            status="PASS";
        }catch(Unavailable e){status="UNAVAILABLE";detail=e.getMessage();}
         catch(Throwable t){detail=t.getClass().getSimpleName()+": "+t.getMessage();}
        finally{
            try{
                if(injected){vmSet("ready",false);vmSet("token",null);jobs(null);}
                if(mock!=null)mock.close();
                if(current!=null&&!current.isDestroyed())ui(()->{current.finishAndRemoveTask();return null;});
                if(before!=null){SharedPreferences.Editor ed=prefs.edit();
                    if(before.containsKey("daily_update_check"))ed.putBoolean("daily_update_check",(Boolean)before.get("daily_update_check"));else ed.remove("daily_update_check");
                    if(before.containsKey("entries"))ed.putString("entries",(String)before.get("entries"));else ed.remove("entries");
                    req(ed.commit(),"preference cleanup");}
            }catch(Throwable cleanup){status="FAIL";detail+="; cleanup: "+cleanup.getClass().getSimpleName();}
            out.putString("stream","\nACCORD_QA "+scenario+" "+status+" "+detail+"\n");
            finish("PASS".equals(status)?Activity.RESULT_OK:Activity.RESULT_CANCELED,out);
        }
    }
    static final class Unavailable extends Exception{Unavailable(String m){super(m);}}
    void orient(int requested,int expected)throws Exception{
        ui(()->{current.setRequestedOrientation(requested);return null;});
        await("actual orientation "+expected,10,()->ui(()->current.getResources().getConfiguration().orientation==expected));
    }
    void rotation()throws Exception{
        orient(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT,Configuration.ORIENTATION_PORTRAIT);Rect p=win();has("+ Add");inside("+ Add");
        orient(ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE,Configuration.ORIENTATION_LANDSCAPE);Rect l=win();
        req(l.width()>p.width()&&l.height()<p.height(),"window did not rotate");has("+ Add");inside("+ Add");inside("Settings");
        click("+ Add");has("Add workspace");back();
        orient(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT,Configuration.ORIENTATION_PORTRAIT);has("+ Add");inside("+ Add");
    }
    void split()throws Exception{
        Rect initial=win();Intent side=new Intent(Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK|Intent.FLAG_ACTIVITY_LAUNCH_ADJACENT|Intent.FLAG_ACTIVITY_MULTIPLE_TASK);
        String other=side.resolveActivity(current.getPackageManager())==null?"com.android.settings":side.resolveActivity(current.getPackageManager()).getPackageName();
        ui(()->{current.startActivity(side);return null;});
        try{await("real system multi-window",9,()->ui(()->current.isInMultiWindowMode()));}
        catch(AssertionError absent){throw new Unavailable("system launcher did not create an adjacent split; use a split-capable API 32+ launcher in tablet mode");}
        Rect a=win();req(a.width()<initial.width()||a.height()<initial.height(),"split did not shrink target");
        Rect peer=null,host=null;AccessibilityNodeInfo app=null;
        for(AccessibilityWindowInfo w:getUiAutomation().getWindows()){
            AccessibilityNodeInfo n=w.getRoot();if(n==null||w.getType()!=AccessibilityWindowInfo.TYPE_APPLICATION)continue;
            Rect r=new Rect();w.getBoundsInScreen(r);String pkg=val(n.getPackageName());
            if(other.equals(pkg))peer=r;if(PKG.equals(pkg)){host=r;app=n;}
        }
        req(host!=null&&peer!=null&&!host.isEmpty()&&!peer.isEmpty()&&!Rect.intersects(host,peer),"two non-overlapping app windows required, not fullscreen/freeform emulation");
        for(String s:new String[]{"+ Add","Settings","This phone"}){
            Rect r=rect(find(app,s,false));req(!r.isEmpty()&&host.contains(r),"clipped split control "+s);
        }
    }
    Rect ime(){for(AccessibilityWindowInfo w:getUiAutomation().getWindows())if(w.getType()==AccessibilityWindowInfo.TYPE_INPUT_METHOD){Rect r=new Rect();w.getBoundsInScreen(r);if(!r.isEmpty())return r;}return new Rect();}
    void keyboard()throws Exception{
        click("Pair with PC or VPS");AccessibilityNodeInfo n=edit(0);
        req(n.performAction(AccessibilityNodeInfo.ACTION_CLICK),"cannot focus workspace field");
        try{await("visible software IME",8,()->!ime().isEmpty());}catch(AssertionError e){throw new Unavailable("no visible software IME; enable docked soft keyboard for test hardware");}
        type(0,RECORD);await("focused input retains QA text",3,()->node(RECORD)!=null);
        for(String s:new String[]{RECORD,"Pair","Cancel"}){
            Rect r=rect(node(s)),k=ime();req(!r.isEmpty()&&!k.isEmpty()&&r.bottom<=k.top,"IME obscures "+s);
        }
        back();await("IME dismissed",5,()->ime().isEmpty());has("Pair");click("Cancel");has("+ Add");
    }
    void pair()throws Exception{
        click("Pair with PC or VPS");edit(2);
        type(0,RECORD);type(1,"http://127.0.0.1:"+mock.port());type(2,"a0b1c2d3");click("Pair");
        await("workspace WebView",15,()->browser()!=null);has(RECORD);
        req(mock.pairs.get()==1&&mock.checks.get()>=2,"missing pairing and authenticated reopening");
    }
    Object browser()throws Exception{return ui(()->field(current,"browser").get(current));}
    void restore()throws Exception{
        mock=new Fixture(0);pair();Activity old=current;int count=mock.checks.get();
        ui(()->{old.recreate();return null;});
        await("new resumed Activity",10,()->current!=old&&!current.isDestroyed());
        await("existing record reopens without tapping",14,()->browser()!=null&&node(RECORD)!=null);
        req(mock.pairs.get()==1&&mock.checks.get()>count,"restoration did not revalidate saved workspace");
    }
    void reconnect()throws Exception{
        mock=new Fixture(0);pair();click("Workspaces");has("Open workspace "+RECORD);
        mock.offline=true;click("Open workspace "+RECORD);
        await("offline status",12,()->find(root(),"Server returned HTTP 503",true)!=null);
        req(browser()==null&&mock.pairs.get()==1,"offline open must not show stale browser or pair again");
        mock.offline=false;click("Open workspace "+RECORD);await("reconnected",15,()->browser()!=null&&node(RECORD)!=null);
        req(mock.pairs.get()==1,"recovery must reuse same record");
    }
    void duplicate()throws Exception{
        req(!installed(),"refusing to inject fake session alongside installed Linux");
        mock=new Fixture(8787); // bind first: never contacts an existing Linux engine
        injected=true;vmSet("token",Fixture.TOKEN);jobs(Fixture.TOKEN);vmSet("ready",true);
        click("Settings");click("Harnesses");click("Install");has("Install Codex?");click("Install");
        req(mock.accepted.await(6,TimeUnit.SECONDS),"no observed install POST");
        back();click("Harnesses");mock.release.countDown();req(mock.dropped.await(5,TimeUnit.SECONDS),"no simulated lost acknowledgement");
        await("known or uncertain install state",12,()->find(root(),"Installation outcome unknown",true)!=null||node("Install")!=null&&node("Install").isEnabled());
        // If a regression exposes an enabled retry, use the rendered controls: the wire counter must detect the second POST.
        if(node("Install")!=null&&node("Install").isEnabled()){
            click("Install");has("Install Codex?");click("Install");
            await("second wire request",8,()->mock.posts.get()>1);
        }
        req(mock.posts.get()==1,"observed "+mock.posts.get()+" POST /harnesses/install (expected exactly one)");
        JSONObject sent=new JSONObject(mock.lastPayload);
        req(sent.getBoolean("confirm")&&sent.getString("action").equals("install")&&sent.getString("client").equals("codex"),"wrong confirmation payload");
        req(find(root(),"Installation outcome unknown",true)!=null,"uncertain outcome not surfaced");
        back();click("Harnesses");await("uncertainty survives reopening",8,()->find(root(),"Installation outcome unknown",true)!=null);
        req(mock.posts.get()==1,"POST replayed on re-entry");
    }
    void guest()throws Exception{
        if(!"yes".equals(args.getString("guestFixture"))||!installed())throw new Unavailable("requires preprovisioned disposable ARM64 guest and guestFixture=yes; no installation performed");
        String old=null;
        try{
            for(int i=0;i<2;i++){
                click("This phone");has("Start Linux");click("Start Linux");await("guest ready",240,()->ready()&&vmField("token")!=null);
                String token=(String)vmField("token");req(!token.isEmpty()&&!token.equals(old),"guest session did not rotate");old=token;
                await("running guest workspace",25,()->browser()!=null);click("Workspaces");click("This phone");click("Stop Linux");await("graceful stop",95,()->!running());
                has("Start Linux");req(vmField("token")==null,"stopped guest retained active token");click("Close");has("This phone");
            }
        }finally{
            // Explicitly started disposable fixture only. Never kill processes or clear disks.
            if(running()){Method stop=vm.getClass().getDeclaredMethod("stop");stop.setAccessible(true);stop.invoke(vm);
                await("cleanup of QA guest",100,()->!running());}
        }
    }
}
