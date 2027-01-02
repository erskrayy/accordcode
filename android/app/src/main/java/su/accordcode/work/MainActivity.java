package su.accordcode.work;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.ActivityNotFoundException;
import android.content.SharedPreferences;
import android.content.ClipboardManager;
import android.content.ClipData;
import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Handler;
import android.os.Looper;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.content.res.ColorStateList;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.text.InputType;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.*;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONArray;
import org.json.JSONObject;

public final class MainActivity extends Activity {
    private int BG=0xff111315,PANEL=0xff191c20,HIGH=0xff22262b;
    private int TEXT=0xffe4e8ec,MUTED=0xffa2aab4,BLUE=0xff9bcbff,ON_BLUE=0xff10283f;
    private int GREEN=0xff8bd5ac,RED=0xffffb4ab,DIVIDER=0xff343b43,SECONDARY=0xff22262b;
    private boolean lightTheme;
    private String mobileStyle="",mobileWorkspaceScript="";
    private static final int ENABLE_LINUX_NOTIFICATIONS = 103;
    private SharedPreferences prefs;
    private JSONArray entries = new JSONArray();
    private LinearLayout root;
    private TextView status;
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final Handler ui = new Handler(Looper.getMainLooper());
    private AlertDialog linuxDialog;
    private TextView linuxStatus;
    private EmbeddedLinux vm;
    private final ExecutorService updateWorker = Executors.newSingleThreadExecutor();
    private boolean updateChecking, updateManualRequested;
    private Updates.Release availableUpdate;
    private volatile int generation = 0;
    private boolean busy = false;
    private PhoneChatUi phoneChat;
    private boolean phoneChatActive, autoStartConsidered;
    private final ExecutorService locationWorker=Executors.newSingleThreadExecutor();
    private final java.util.Map<String,LocationCheck> locationChecks=new java.util.HashMap<>();
    private final java.util.Set<String> locationChecking=new java.util.HashSet<>();
    private static final class LocationCheck{
        final boolean available;final String status,workspace;
        LocationCheck(boolean a,String s,String w){available=a;status=s;workspace=w;}
    }

    private boolean compatibilityUi,recoveryScreen;
    private volatile boolean activityDead;
    private static final String UI_STATE_VERSION="accordcode_ui_state_version";
    private static final int CURRENT_UI_STATE=10010;
    private String startupStage="theme";
    private boolean sameUiState(Bundle state){
        try{return state!=null&&state.getInt(UI_STATE_VERSION,-1)==CURRENT_UI_STATE;}
        catch(RuntimeException|LinkageError invalid){startupWarning("old UI state",invalid);return false;}
    }
    @Override protected void onSaveInstanceState(Bundle out){
        super.onSaveInstanceState(out);out.putInt(UI_STATE_VERSION,CURRENT_UI_STATE);
        // Keep only an explicit user-requested service start across an OEM
        // recreation of the permission dialog. Never save an OAuth code/token.
        out.putBoolean("start_after_notification_prompt",startAfterNotificationPrompt);
        out.putBoolean("start_when_resumed",startWhenResumed);
        if(phoneChatActive&&phoneChat!=null)out.putString("phone_chat_id",phoneChat.selectedId());
    }
    @Override protected void onRestoreInstanceState(Bundle state){
        if(sameUiState(state))try{super.onRestoreInstanceState(state);}catch(RuntimeException|LinkageError invalid){startupWarning("restore UI state",invalid);}
    }
    @Override public void onCreate(Bundle state) {
        // Existing workspaces, Linux disks, keys and connection credentials remain untouched.
        // A bad preference or an OEM window/drawable implementation must not make launch fatal.
        try {
            prefs=getSharedPreferences("workspaces",MODE_PRIVATE);
            String theme=StartupPrefs.theme(prefs.getAll());
            compatibilityUi=StartupPrefs.safeMode(prefs.getAll());
            lightTheme=theme.equals("light")||(theme.equals("system")&&(getResources().getConfiguration().uiMode&android.content.res.Configuration.UI_MODE_NIGHT_MASK)!=android.content.res.Configuration.UI_MODE_NIGHT_YES);
            if(lightTheme){setTheme(compatibilityUi?android.R.style.Theme_Material_Light_NoActionBar:R.style.AccordLightTheme);BG=0xfff6f8fa;PANEL=0xffffffff;HIGH=0xffe7ebf0;TEXT=0xff17212b;MUTED=0xff5d6874;BLUE=0xff265e90;ON_BLUE=0xffffffff;GREEN=0xff266c42;RED=0xffad2924;DIVIDER=0xffd2d8df;SECONDARY=HIGH;}
            else if(compatibilityUi)setTheme(android.R.style.Theme_Material_NoActionBar);
            if(!compatibilityUi && theme.equals("system"))applyDynamicAccent();
        } catch(RuntimeException|LinkageError failure) {
            startupWarning("theme",failure);compatibilityUi=true;
            try{setTheme(android.R.style.Theme_Material_NoActionBar);}catch(RuntimeException ignored){}
        }
        // Only transient view state is versioned; durable workspace preferences and VM data are untouched.
        super.onCreate(sameUiState(state)?state:null);
        if(sameUiState(state))try{
            startAfterNotificationPrompt=state.getBoolean("start_after_notification_prompt",false);
            startWhenResumed=state.getBoolean("start_when_resumed",false);
        }catch(RuntimeException invalid){startupWarning("restore notification start",invalid);}
        try {
            startupStage="assets";
            try(java.io.InputStream in=getAssets().open("mobile-material.css")){
                java.io.ByteArrayOutputStream bytes=new java.io.ByteArrayOutputStream();byte[] buffer=new byte[4096];for(int n;(n=in.read(buffer))!=-1;)bytes.write(buffer,0,n);
                mobileStyle=bytes.toString("UTF-8");
            }catch(Exception ignored){}
            try(java.io.InputStream in=getAssets().open("mobile-workspace.js")){
                java.io.ByteArrayOutputStream bytes=new java.io.ByteArrayOutputStream();byte[] buffer=new byte[4096];for(int n;(n=in.read(buffer))!=-1;)bytes.write(buffer,0,n);
                mobileWorkspaceScript=bytes.toString("UTF-8");
            }catch(Exception ignored){}
            startupStage="window";
            try{getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);}catch(RuntimeException failure){startupWarning("window",failure);}
            startupStage="workspace preferences";
            prefs = getSharedPreferences("workspaces", MODE_PRIVATE);
            try { entries = new JSONArray(StartupPrefs.string(prefs.getAll(),"entries","[]")); }
            catch (Exception ignored) { entries = new JSONArray(); }
            startupStage="Linux state";
            vm = EmbeddedLinux.get(this);
            startupStage="phone chat screen";
            initPhoneChat();
            showPhoneChats();
            startupStage="notification target";
            try{
                Intent target=getIntent();
                if(target!=null && LinuxService.OPEN_WORKSPACE.equals(target.getAction()))openNotificationTarget(target);
                else if(sameUiState(state)){
                    String chat=state.getString("phone_chat_id");
                    if(chat!=null)phoneChat.restoreChat(chat);
                    // Legacy workspace sessions remain on their server. Never reopen
                    // a separate chat client during a saved-state restoration.

                }
            }catch(RuntimeException failure){startupWarning(startupStage,failure);}
            startupStage="update check";
            try{if(StartupPrefs.updateDue(prefs.getAll(),System.currentTimeMillis()))checkUpdates(false);}catch(RuntimeException failure){startupWarning(startupStage,failure);}
        }catch(RuntimeException|LinkageError failure){showStartupRecovery(startupStage,failure);}
    }
    private static String startupDiagnostic(String stage,Throwable failure){
        String location="";
        for(StackTraceElement frame:failure.getStackTrace()){
            if(frame.getClassName().startsWith("su.accordcode.work.")){location=" / "+frame.getClassName().substring("su.accordcode.work.".length())+"."+frame.getMethodName()+":"+frame.getLineNumber();break;}
        }
        // Exception messages can include user paths, endpoint addresses or credentials. Never copy them.
        return stage+": "+failure.getClass().getSimpleName()+location;
    }
    private static void startupWarning(String stage,Throwable failure){android.util.Log.w("AccordCodeStartup",startupDiagnostic(stage,failure));}
    private void showStartupRecovery(String stage,Throwable failure){
        recoveryScreen=true;final String diagnostic=startupDiagnostic(stage,failure);startupWarning(stage,failure);
        LinearLayout panel=new LinearLayout(this);panel.setOrientation(LinearLayout.VERTICAL);panel.setPadding(dp(20),dp(28),dp(20),dp(20));
        panel.setBackgroundColor(BG);root=panel;setContentView(panel);
        TextView title=new TextView(this);title.setText("AccordCode recovery");title.setTextSize(24);title.setTextColor(TEXT);panel.addView(title);
        TextView note=new TextView(this);note.setText("Could not restore the normal screen. Your workspaces, API connections and Linux disk have not been deleted.\n\n"+diagnostic);note.setTextSize(15);note.setTextColor(TEXT);note.setPadding(0,dp(12),0,dp(16));panel.addView(note);
        Button retry=new Button(this);retry.setText(compatibilityUi?"Retry launch":"Start with compatible interface");retry.setAllCaps(false);retry.setOnClickListener(v->{
            try{getSharedPreferences("workspaces",MODE_PRIVATE).edit().putBoolean("startup_compatibility_ui",true).apply();}catch(RuntimeException ignored){}
            recreate();
        });panel.addView(retry);
        Button copy=new Button(this);copy.setText("Copy error details");copy.setAllCaps(false);copy.setOnClickListener(v->{
            try{ClipboardManager clip=(ClipboardManager)getSystemService(CLIPBOARD_SERVICE);if(clip!=null)clip.setPrimaryClip(ClipData.newPlainText("AccordCode startup",diagnostic));}catch(RuntimeException ignored){}
        });panel.addView(copy);
        applySystemBars();
    }
    private static String colorCss(int color){return String.format(java.util.Locale.ROOT,"#%06x",color&0xffffff);}
    private void applyDynamicAccent(){
        if(android.os.Build.VERSION.SDK_INT<31)return;
        try{
            int accent=getResources().getIdentifier(lightTheme?"system_accent1_700":"system_accent1_200","color","android");
            if(accent!=0){int candidate=getColor(accent);if(MobileUiPolicy.acceptAccent(candidate,BG,ON_BLUE))BLUE=candidate;}
        }catch(RuntimeException|LinkageError ignored){}
    }
    private boolean edgeToEdge;
    private Object backCallback;
    private void applySystemBars(){
        // These cosmetic calls are not part of startup correctness. Some Android OEM
        // windows do not have an InsetsController until attached; use the stable
        // legacy decor flags instead of accessing a not-yet-attached controller.
        try{
            android.view.Window window=getWindow();if(window==null)return;
            if(android.os.Build.VERSION.SDK_INT>=30&&!compatibilityUi&&!recoveryScreen){
                window.setDecorFitsSystemWindows(false);
                edgeToEdge=true;
                window.setStatusBarColor(Color.TRANSPARENT);window.setNavigationBarColor(Color.TRANSPARENT);
                window.setNavigationBarContrastEnforced(false);
            }else {edgeToEdge=false;if(android.os.Build.VERSION.SDK_INT>=30)window.setDecorFitsSystemWindows(true);window.setStatusBarColor(BG);window.setNavigationBarColor(BG);}
            View decor=window.getDecorView();if(decor==null)return;
            int flags=View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR|View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            int existing=decor.getSystemUiVisibility();decor.setSystemUiVisibility(lightTheme?existing|flags:existing&~flags);
        }catch(RuntimeException|LinkageError failure){startupWarning("system bars",failure);}
    }
    @Override public void onWindowFocusChanged(boolean focused){super.onWindowFocusChanged(focused);if(focused&&root!=null)applySystemBars();}

    private void fitInsets(View view){
        if(!edgeToEdge||android.os.Build.VERSION.SDK_INT<30)return;
        view.setOnApplyWindowInsetsListener((v,insets)->{
            android.graphics.Insets bars=insets.getInsets(android.view.WindowInsets.Type.systemBars()|android.view.WindowInsets.Type.displayCutout());
            android.graphics.Insets keyboard=insets.getInsets(android.view.WindowInsets.Type.ime());
            v.setPadding(bars.left,bars.top,bars.right,Math.max(bars.bottom,keyboard.bottom));
            return insets;
        });
        view.requestApplyInsets();
    }
    private void syncBack(){
        if(android.os.Build.VERSION.SDK_INT<33||compatibilityUi)return;
        try{
            boolean nested=settingsPage!=null||phoneChatActive&&phoneChat!=null&&phoneChat.nested();
            if(nested&&backCallback==null){
                android.window.OnBackInvokedCallback callback=this::onBackPressed;
                getOnBackInvokedDispatcher().registerOnBackInvokedCallback(android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,callback);backCallback=callback;
            }else if(!nested&&backCallback!=null){
                getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback((android.window.OnBackInvokedCallback)backCallback);backCallback=null;
            }
        }catch(RuntimeException|LinkageError ignored){}
    }
    private void adaptiveBody(ScrollView scroll,LinearLayout body,int maxWidth){
        scroll.setFillViewport(false);
        // Update after actual layout, including rotation, split-screen and tablets.
        scroll.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob)->{
            int inset=MobileUiPolicy.contentInset(r-l,dp(maxWidth),dp(12));
            if(body.getPaddingLeft()!=inset)body.setPadding(inset,body.getPaddingTop(),inset,body.getPaddingBottom());
        });
    }
    private int dp(float n) { return (int) (getResources().getDisplayMetrics().density * n + .5f); }
    private LinearLayout column() { LinearLayout l = new LinearLayout(this); l.setOrientation(LinearLayout.VERTICAL); return l; }
    private LinearLayout row() { LinearLayout l = new LinearLayout(this); l.setGravity(Gravity.CENTER_VERTICAL); return l; }
    private LinearLayout.LayoutParams fill(int height) { return new LinearLayout.LayoutParams(-1, height < 0 ? height : dp(height)); }
    private LinearLayout.LayoutParams grow() { return new LinearLayout.LayoutParams(0, -2, 1); }
    private TextView label(String text, float sp, int color) {
        TextView t = new TextView(this);
        t.setText(text); t.setTextColor(color); t.setTextSize(sp);
        t.setFontFeatureSettings("kern, tnum"); t.setIncludeFontPadding(false); t.setGravity(Gravity.CENTER_VERTICAL);
        return t;
    }
    private TextView strong(String text, float sp, int color) {
        TextView t = label(text, sp, color); t.setTypeface(Typeface.create("sans-serif-medium",Typeface.NORMAL)); return t;
    }
    private GradientDrawable shape(int color, int radius) {
        GradientDrawable d = new GradientDrawable(); d.setColor(color); d.setCornerRadius(dp(radius)); return d;
    }
    private android.graphics.drawable.Drawable buttonBg(int color, int radius) {
        if(compatibilityUi)return shape(color,radius);
        try{return new RippleDrawable(ColorStateList.valueOf(lightTheme?0x19000000:0x28ffffff),shape(color,radius),shape(Color.WHITE,radius));}
        catch(RuntimeException|LinkageError failure){startupWarning("ripple",failure);return shape(color,radius);}
    }
    private Button button(String text, boolean accent, View.OnClickListener action) {
        Button b = new Button(this); b.setText(text); b.setAllCaps(false); b.setTextSize(14); b.setTypeface(Typeface.DEFAULT,Typeface.NORMAL);
        b.setMinHeight(dp(48)); b.setMinimumHeight(dp(48)); b.setMinWidth(dp(48)); b.setMinimumWidth(dp(48));
        b.setPadding(dp(12), dp(5), dp(12), dp(5)); b.setTextColor(accent ? ON_BLUE : TEXT);
        if(!compatibilityUi){
            try{
                GradientDrawable normal=shape(accent?BLUE:SECONDARY,8);
                android.graphics.drawable.StateListDrawable states=new android.graphics.drawable.StateListDrawable();
                states.addState(new int[]{-android.R.attr.state_enabled},shape(HIGH,8));
                states.addState(new int[]{},new RippleDrawable(ColorStateList.valueOf(lightTheme?0x18000000:0x30ffffff),normal,shape(Color.WHITE,8)));
                b.setTextColor(new ColorStateList(new int[][]{new int[]{-android.R.attr.state_enabled},new int[]{}},new int[]{MUTED,accent?ON_BLUE:TEXT}));b.setBackground(states);
            }catch(RuntimeException|LinkageError failure){startupWarning("button appearance",failure);b.setBackground(shape(accent?BLUE:SECONDARY,8));}
        }
        b.setLetterSpacing(0f); b.setElevation(0); b.setStateListAnimator(null); b.setOnClickListener(action); return b;
    }
    private void spacer(LinearLayout parent, int height) { parent.addView(new View(this), fill(height)); }
    private void pad(LinearLayout l, int n) { l.setPadding(dp(n),dp(n),dp(n),dp(n)); }

    private void base() {
        root = column(); root.setBackgroundColor(BG); setContentView(root);applySystemBars();fitInsets(root);syncBack();
    }
    private Button iconButton(String glyph, String description, View.OnClickListener action) {
        Button b=button(glyph,false,action);b.setTextSize(20);b.setPadding(0,0,0,0);
        b.setContentDescription(description);b.setBackground(buttonBg(Color.TRANSPARENT,8));return b;
    }
    private void rule(LinearLayout parent) {
        View divider = new View(this); divider.setBackgroundColor(DIVIDER);
        parent.addView(divider,new LinearLayout.LayoutParams(-1,dp(1)));
    }
    private void sectionLabel(LinearLayout parent,String text) {
        TextView title=strong(text,12,MUTED);title.setPadding(dp(4),dp(12),dp(4),dp(6));parent.addView(title);
    }
    // A group clips the pressed state at its outside corners, but not at the seam
    // between rows. The seam follows the text column and never encloses a row.
    private LinearLayout group(LinearLayout parent){
        LinearLayout group=column();group.setBackground(shape(PANEL,9));group.setClipToOutline(true);
        parent.addView(group,fill(-2));return group;
    }
    private void seam(LinearLayout group,int left){
        View line=new View(this);line.setBackgroundColor(DIVIDER);
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,1);lp.leftMargin=dp(left);lp.rightMargin=dp(12);group.addView(line,lp);
    }
    private View deviceGlyph(boolean local){
        FrameLayout tile=new FrameLayout(this);tile.setBackground(shape(Color.TRANSPARENT,8));
        tile.addView(new NavigationGlyph(local?1:3,MUTED),new FrameLayout.LayoutParams(dp(20),dp(20),Gravity.CENTER));
        return tile;
    }
    private void compactEntry(LinearLayout parent,String mark,String title,String sub,View.OnClickListener action) {
        LinearLayout line=row();line.setPadding(dp(10),dp(8),dp(12),dp(8));line.setMinimumHeight(dp(56));
        line.setBackground(buttonBg(Color.TRANSPARENT,0));
        line.addView(deviceGlyph(!"⇄".equals(mark)),new LinearLayout.LayoutParams(dp(24),dp(24)));
        LinearLayout words=column();words.setPadding(dp(8),0,dp(8),0);
        words.addView(strong(title,15,TEXT));spacer(words,3);words.addView(label(sub,13,MUTED));
        line.addView(words,grow());line.addView(label("›",20,MUTED));
        line.setClickable(true);line.setFocusable(true);line.setContentDescription(title+", "+sub);line.setOnClickListener(action);
        parent.addView(line,fill(-2));
    }
    private void initPhoneChat(){
        phoneChat=new PhoneChatUi(this,new PhoneChatUi.Host(){
            public void displayPhonePage(View page){
                if(activityDead||!phoneChatActive)return;
                base();root.addView(page,new LinearLayout.LayoutParams(-1,-1));syncBack();
            }
            public void openLinux(){showLinuxHelp();}
            public void openSettings(){showAppMenu();}
            public java.util.List<PhoneChatUi.Location> locations(){return executionLocations();}
            public void checkLocation(String id,boolean offerTrust,Runnable complete){checkExecutionLocation(id,offerTrust,complete);}
        },BG,PANEL,HIGH,TEXT,MUTED,BLUE,ON_BLUE,RED,DIVIDER);
    }
    private java.util.List<PhoneChatUi.Location> executionLocations(){
        java.util.ArrayList<PhoneChatUi.Location> list=new java.util.ArrayList<>();
        boolean ready=vm!=null&&vm.ready&&!vm.stopping&&vm.token!=null;
        LocationCheck local=locationChecks.get(EmbeddedLinux.LOCAL_ID);
        String status=vm==null?"Starting runtime controller":vm.busy||vm.stopping?vm.displayStatus():ready?(local==null?"Running · access checked on selection":local.status):
            !vm.available()?"Unavailable on this device":vm.installed()?"Installed · stopped":"Not installed";
        final String localToken=ready?vm.token:null;
        list.add(new PhoneChatUi.Location(EmbeddedLinux.LOCAL_ID,"This phone · Debian",status,ready&&(local==null||local.available),
            ConnectionPolicy.LOCAL_ORIGIN,ready?()->new WorkspaceExecutionClient(EmbeddedLinux.LOCAL_ID,ConnectionPolicy.LOCAL_ORIGIN,localToken):null));
        for(int i=0;i<entries.length();i++){
            JSONObject item=entries.optJSONObject(i);if(item==null)continue;String id=item.optString("id");
            if(id.isEmpty()||EmbeddedLinux.LOCAL_ID.equals(id))continue;
            try{
                Endpoint endpoint=Endpoint.parse(item.getString("origin"));final JSONObject encrypted=new JSONObject(item.getJSONObject("token").toString());
                boolean paired=ConnectionPolicy.paired(endpoint.origin,item.optString("role"));boolean approved="approved".equals(item.optString("status"))&&ConnectionPolicy.supportsRole(paired,endpoint,item.optString("role"));
                LocationCheck cached=locationChecks.get(id);String desc=approved?(cached==null?"Paired · verify access on selection":cached.status):"Awaiting approval or not authorized";
                list.add(new PhoneChatUi.Location(id,item.optString("name","Remote PC / VPS"),desc,approved&&(cached==null||cached.available),
                    endpoint.origin,approved?()->new WorkspaceExecutionClient(id,endpoint.origin,Vault.decrypt(id,endpoint,encrypted)):null));
            }catch(Exception invalid){}
        }return list;
    }
    private void checkExecutionLocation(String id,boolean offerTrust,Runnable complete){
        if(id==null||id.isEmpty()||locationChecking.contains(id)){if(complete!=null)complete.run();return;}
        final boolean local=EmbeddedLinux.LOCAL_ID.equals(id);
        final Endpoint endpoint;final String direct;final JSONObject encrypted;
        try{
            if(local){
                if(vm==null||!vm.ready||vm.stopping||vm.token==null){locationChecks.remove(id);if(complete!=null)complete.run();return;}
                endpoint=Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN);direct=vm.token;encrypted=null;
            }else{
                JSONObject record=null;for(int i=0;i<entries.length();i++){JSONObject item=entries.optJSONObject(i);if(item!=null&&id.equals(item.optString("id"))){record=item;break;}}
                if(record==null||!"approved".equals(record.optString("status"))){if(complete!=null)complete.run();return;}
                endpoint=Endpoint.parse(record.getString("origin"));if(!ConnectionPolicy.supportsRole(ConnectionPolicy.paired(endpoint.origin,record.optString("role")),endpoint,record.optString("role")))throw new IOException();
                encrypted=new JSONObject(record.getJSONObject("token").toString());direct=null;
            }
        }catch(Exception invalid){locationChecks.put(id,new LocationCheck(false,"Invalid or expired connection",""));if(complete!=null)complete.run();return;}
        locationChecking.add(id);
        locationWorker.execute(()->{
            try{
                String token=local?direct:Vault.decrypt(id,endpoint,encrypted);ApiClient api=new ApiClient(endpoint);
                JSONObject capability=api.get("/execution/capabilities",token);boolean available=capability.optBoolean("available",false);
                String workspace=capability.optString("workspace"),reason=capability.optString("reason","Execution unavailable");
                runOnUiThread(()->{
                    locationChecking.remove(id);if(activityDead)return;
                    String summary=available?("Ready"+(workspace.isEmpty()?"":" · "+workspace)):reason;
                    locationChecks.put(id,new LocationCheck(available,summary,workspace));if(complete!=null)complete.run();
                    if(local&&offerTrust&&!available&&!workspace.isEmpty()&&reason.toLowerCase(java.util.Locale.ROOT).contains("trust")&&screenForeground&&phoneChatActive&&phoneChat!=null&&phoneChat.isLocationSelected(id)){
                        new AlertDialog.Builder(this).setTitle("Trust Debian workspace?").setMessage("Allow tools in this exact local workspace:\n"+workspace+"\n\nIndividual actions still follow workspace approval and tool policy.")
                            .setNegativeButton("Cancel",null).setPositiveButton("Trust this workspace",(d,w)->{
                                if(!vm.ready||vm.stopping||!java.util.Objects.equals(direct,vm.token)||phoneChat==null||!phoneChat.isLocationSelected(id))return;
                                locationWorker.execute(()->{try{
                                    JSONObject current=api.get("/execution/capabilities",direct);
                                    if(!workspace.equals(current.optString("workspace")))throw new IOException();
                                    api.post("/desktop/workspace",direct,new JSONObject().put("trust",true));
                                    runOnUiThread(()->checkExecutionLocation(id,false,complete));
                                }catch(Exception error){runOnUiThread(()->Toast.makeText(this,"Could not trust this workspace. Check Debian status.",Toast.LENGTH_LONG).show());}});
                            }).show();
                    }
                });
            }catch(Exception error){runOnUiThread(()->{locationChecking.remove(id);if(activityDead)return;locationChecks.put(id,new LocationCheck(false,"Unavailable · verify host, approval and updated broker",""));if(complete!=null)complete.run();});}
        });
    }
    private void showPhoneChats(){
        generation++;busy=false;clearSettingsPage(false);status=null;
        phoneChatActive=true;
        if(phoneChat==null)initPhoneChat();
        phoneChat.showHome();syncBack();
    }
    private void showPhoneChatProviders(){
        clearSettingsPage(false);
        if(!phoneChatActive){showPhoneChats();}
        phoneChat.showProfiles();syncBack();
    }
    private void showWorkspaces(String message) {
        if(!phoneChatActive)showPhoneChats();
        if(phoneChat!=null)phoneChat.hide();generation++;busy=false;
        LinearLayout body=settingsScreen("Execution locations",this::showAppMenu,false);
        status=label(message,14,message.isEmpty()?MUTED:RED);status.setVisibility(message.isEmpty()?View.GONE:View.VISIBLE);status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);body.addView(status,fill(-2));
        sectionLabel(body,"On this device");LinearLayout local=group(body);
        settingsRow(local,"This phone · Debian",vm.ready?"Running":vm.busy?vm.displayStatus():vm.installed()?"Installed · stopped":"Not installed",this::showLinuxHelp);
        sectionLabel(body,"Paired PC / VPS");LinearLayout remote=group(body);
        settingsRow(remote,"Pair with PC or VPS","Connect an authorized execution location",()->addProject(null,true));
        for(int i=0;i<entries.length();i++){JSONObject item=entries.optJSONObject(i);if(item==null||EmbeddedLinux.LOCAL_ID.equals(item.optString("id")))continue;seam(remote,12);addWorkspaceRow(remote,item);}
        sectionLabel(body,"Legacy history");TextView note=label("Earlier Debian and remote conversations remain in their original workspaces. They are not imported, deleted, or sent to the phone provider.",13,MUTED);body.addView(note,fill(-2));
    }
    private void navItem(LinearLayout nav,String title,int icon,boolean selected,Runnable action){
        LinearLayout item=column();item.setGravity(Gravity.CENTER);item.setMinimumHeight(dp(48));item.setBackground(buttonBg(selected?HIGH:Color.TRANSPARENT,8));
        android.widget.FrameLayout pill=new android.widget.FrameLayout(this);
        pill.setBackgroundColor(Color.TRANSPARENT);
        View glyph=new NavigationGlyph(icon,selected?TEXT:MUTED);
        android.widget.FrameLayout.LayoutParams glyphParams=new android.widget.FrameLayout.LayoutParams(dp(24),dp(24),Gravity.CENTER);
        pill.addView(glyph,glyphParams);item.addView(pill,new LinearLayout.LayoutParams(dp(36),dp(24)));
        TextView text=label(title,12,selected?TEXT:MUTED);text.setGravity(Gravity.CENTER);item.addView(text);
        item.setContentDescription(title);item.setSelected(selected);item.setFocusable(true);item.setClickable(true);item.setOnClickListener(v->action.run());
        LinearLayout.LayoutParams itemParams=new LinearLayout.LayoutParams(0,-2,1); itemParams.setMargins(dp(2),0,dp(2),0); nav.addView(item,itemParams);
    }
    private final class NavigationGlyph extends View{
        final int icon,color;
        NavigationGlyph(int icon,int color){super(MainActivity.this);this.icon=icon;this.color=color;setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);}
        @Override protected void onDraw(android.graphics.Canvas canvas){
            super.onDraw(canvas);canvas.save();canvas.scale(getWidth()/24f,getHeight()/24f);
            android.graphics.Paint p=new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);p.setColor(color);p.setStrokeWidth(1.8f);p.setStyle(android.graphics.Paint.Style.STROKE);p.setStrokeCap(android.graphics.Paint.Cap.ROUND);p.setStrokeJoin(android.graphics.Paint.Join.ROUND);
            if(icon==0){canvas.drawRoundRect(3,5,21,19,3,3,p);canvas.drawLine(9,5,9,19,p);canvas.drawLine(3,9,21,9,p);}
            else if(icon==1){canvas.drawRoundRect(3,4,21,20,3,3,p);canvas.drawLine(7,9,10,12,p);canvas.drawLine(10,12,7,15,p);canvas.drawLine(13,15,17,15,p);}
            else if(icon==3){canvas.drawRoundRect(2,4,22,17,2,2,p);canvas.drawLine(12,17,12,21,p);canvas.drawLine(8,21,16,21,p);}
            else {canvas.drawCircle(12,12,3,p);for(int i=0;i<8;i++){canvas.save();canvas.rotate(i*45f,12,12);canvas.drawLine(12,3,12,5,p);canvas.restore();}canvas.drawCircle(12,12,7,p);}
            canvas.restore();
        }
    }
    private void showSheet(AlertDialog dialog){
        dialog.show();
        try{
            android.view.Window window=dialog.getWindow();if(window==null)return;
            window.setGravity(Gravity.BOTTOM|Gravity.CENTER_HORIZONTAL);
            // The activity content, unlike display metrics, follows divider drags and side bars.
            final View host=root;
            View.OnLayoutChangeListener resize=(v,l,t,r,b,ol,ot,or,ob)->{
                int available=r-l-v.getPaddingLeft()-v.getPaddingRight();
                window.setGravity(available>=dp(600)?Gravity.CENTER:Gravity.BOTTOM|Gravity.CENTER_HORIZONTAL);
                int width=MobileUiPolicy.dialogWidth(r-l,v.getPaddingLeft(),v.getPaddingRight(),dp(560));
                if(width>0&&window.getAttributes().width!=width)window.setLayout(width,WindowManager.LayoutParams.WRAP_CONTENT);
            };
            if(host!=null){
                resize.onLayoutChange(host,0,0,host.getWidth(),host.getHeight(),0,0,0,0);
                host.addOnLayoutChangeListener(resize);
                window.getDecorView().addOnAttachStateChangeListener(new View.OnAttachStateChangeListener(){
                    public void onViewAttachedToWindow(View v){}
                    public void onViewDetachedFromWindow(View v){host.removeOnLayoutChangeListener(resize);v.removeOnAttachStateChangeListener(this);}
                });
            }
            window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        }catch(RuntimeException|LinkageError ignored){}
    }

    private void showAddMenu() {
        LinearLayout body=column();body.setPadding(dp(12),dp(8),dp(12),dp(12));
        ScrollView scroll=new ScrollView(this);scroll.addView(body);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle("Add workspace").setView(scroll).setNegativeButton("Cancel",null).create();
        LinearLayout choices=group(body);compactEntry(choices,"▣","This phone","Set up Debian",v->{dialog.dismiss();showLinuxHelp();});seam(choices,42);
        compactEntry(choices,"›","Connect running phone engine","Local engine",v->{dialog.dismiss();addProject(null,false);});seam(choices,42);
        compactEntry(choices,"⇄","Pair with PC or VPS","Remote workspace",v->{dialog.dismiss();addProject(null,true);});
        showSheet(dialog);
    }

    private void addWorkspaceRow(LinearLayout body, JSONObject item) {
        String name=item.optString("name","Workspace"),origin=item.optString("origin","");
        boolean local=!ConnectionPolicy.paired(origin,item.optString("role"));
        boolean pending="pending".equals(item.optString("status"));
        LinearLayout card=row();card.setBackground(buttonBg(Color.TRANSPARENT,0));card.setPadding(dp(10),dp(3),dp(4),dp(3));
        card.addView(deviceGlyph(local),new LinearLayout.LayoutParams(dp(24),dp(24)));
        card.setFocusable(true);card.setContentDescription("Manage "+name);card.setOnClickListener(v->workspaceOptions(item));
        LinearLayout words=column();words.setPadding(dp(8),0,0,0);
        TextView title=strong(name,15,TEXT);title.setMaxLines(1);title.setEllipsize(TextUtils.TruncateAt.END);words.addView(title);
        TextView detail=label(pending?"Awaiting approval":local?"Phone Linux":origin,12,MUTED);
        detail.setMaxLines(1);detail.setEllipsize(TextUtils.TruncateAt.END);words.addView(detail);

        words.setMinimumHeight(dp(48));words.setGravity(Gravity.CENTER_VERTICAL);card.addView(words,grow());

        card.addView(iconButton("⋮","Manage "+name,v->workspaceOptions(item)),new LinearLayout.LayoutParams(dp(48),dp(48)));
        body.addView(card,fill(-2));
    }

    private void workspaceOptions(JSONObject item) {
        boolean embedded=EmbeddedLinux.LOCAL_ID.equals(item.optString("id"));
        new AlertDialog.Builder(this).setTitle(item.optString("name","Workspace"))
            .setItems(new String[]{embedded?"Linux runtime":"Check authorization", "Edit connection", "Forget workspace"}, (d, which) -> {
                if (which == 0) {
                    if(embedded)showLinuxHelp();else openProject(item);
                }else if(which==1){if(!embedded)addProject(item,ConnectionPolicy.paired(item.optString("origin"),item.optString("role")));}
                else new AlertDialog.Builder(this).setTitle("Forget this workspace?")
                    .setMessage("This removes the saved connection from this phone. It does not delete Linux projects or sessions. Revoke paired devices on the server separately.")
                    .setNegativeButton("Cancel", null)
                    .setPositiveButton("Forget", (di,w) -> { remove(item.optString("id")); showWorkspaces(""); }).show();
            }).show();
    }
    private EditText field(String hint, String initial, boolean secret) {
        EditText e = new EditText(this); e.setTextSize(15); e.setTextColor(TEXT); e.setHintTextColor(MUTED);
        e.setHint(hint); e.setText(initial); e.setSingleLine(true);
        e.setInputType(InputType.TYPE_CLASS_TEXT | (secret ? InputType.TYPE_TEXT_VARIATION_PASSWORD : InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS));
        e.setPadding(dp(12),dp(9),dp(12),dp(9)); e.setBackground(shape(HIGH,8));
        e.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        if (secret) e.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        return e;
    }

    private void addProject(JSONObject existing, boolean pairing) {
        LinearLayout fields=column();fields.setPadding(dp(12),dp(8),dp(12),dp(8));
        fields.addView(label("Workspace",12,MUTED));spacer(fields,4);
        EditText name=field("e.g. MineFame",existing==null?(pairing?"":"Phone Linux"):existing.optString("name"),false);
        fields.addView(name,fill(48));spacer(fields,11);
        fields.addView(label(pairing?"Engine address (HTTPS)":"Local engine address",12,MUTED));spacer(fields,4);
        EditText url=field(pairing?"https://your-engine.example":ConnectionPolicy.LOCAL_ORIGIN,
            existing!=null?existing.optString("origin"):(pairing?"":ConnectionPolicy.LOCAL_ORIGIN),false);
        url.setSingleLine(true);url.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_URI);fields.addView(url,fill(48));spacer(fields,5);
        fields.addView(label(pairing?"Use the trusted HTTPS address shown by your setup. Local forwarded 127.0.0.1 is also supported.":"Only the phone’s loopback engine is accepted.",12,MUTED));
        spacer(fields,11);
        fields.addView(label(pairing?"Pairing code":"Server token",12,MUTED));spacer(fields,4);
        EditText secret=field(pairing?"8-character code":"Server token","",true);
        if(pairing) secret.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        fields.addView(secret,fill(48));spacer(fields,6);
        String note=pairing?"On the PC/VPS, generate a code, then approve this phone in Devices.":"Paste the token printed by your own Linux terminal.";
        if(existing!=null)note+=" Leave blank to keep a compatible saved credential at the same address.";
        fields.addView(label(note,12,MUTED));
        TextView error=label("",13,RED);error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);spacer(fields,4);fields.addView(error);
        ScrollView wrapper=new ScrollView(this);wrapper.addView(fields);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle(existing==null?(pairing?"Pair with PC or VPS":"Connect phone engine"):"Reconnect workspace")
            .setView(wrapper).setNegativeButton("Cancel",null).setPositiveButton(pairing?"Pair":"Connect",null).create();
        dialog.setOnShowListener(d->{
            if(dialog.getWindow()!=null)dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->{
                try{
                    String projectName=name.getText().toString().trim();
                    if(projectName.isEmpty()||projectName.length()>96||projectName.chars().anyMatch(Character::isISOControl))throw new IllegalArgumentException("Enter a project label (1–96 printable characters).");
                    Endpoint endpoint=ConnectionPolicy.address(url.getText().toString(),pairing);
                    String raw=secret.getText().toString().trim();
                    String id=existing==null?UUID.randomUUID().toString():existing.getString("id");
                    boolean reuse=raw.isEmpty()&&existing!=null&&endpoint.origin.equals(existing.optString("origin"))
                        &&ConnectionPolicy.supportsRole(pairing,endpoint,existing.optString("role"));
                    if(raw.isEmpty()&&!reuse)throw new IllegalArgumentException(pairing?"Enter the one-time pairing code.":"Enter the server token.");
                    String entered=reuse?"":pairing?ConnectionPolicy.pairingCode(raw):raw;
                    if(!pairing&&!reuse)ApiClient.requireToken(entered);
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);
                    dialog.setCancelable(false);error.setTextColor(MUTED);error.setText(pairing?"Registering device…":"Connecting…");
                    worker.execute(()->{
                        try{
                            ApiClient api=new ApiClient(endpoint);api.verifyServer();
                            String token;
                            if(reuse)token=Vault.decrypt(id,endpoint,existing.getJSONObject("token"));
                            else if(pairing){
                                JSONObject response=api.post("/devices/pair",null,new JSONObject().put("name","AccordCode Android · "+projectName).put("code",entered));
                                token=response.getString("token");ApiClient.requireToken(token);
                            }else token=entered;
                            JSONObject me=api.get("/devices/me",token);
                            String state=me.optString("status"),role=me.optString("role");
                            if(!"pending".equals(state)&&!"approved".equals(state))throw new IOException("Device is not authorized.");
                            if(!ConnectionPolicy.supportsRole(pairing,endpoint,role))throw new IOException("Remote administrator tokens are not accepted. Pair this device instead.");
                            JSONObject saved=new JSONObject().put("id",id).put("name",projectName).put("origin",endpoint.origin)
                                .put("status",state).put("role",role).put("device_id",me.optString("device_id")).put("token",Vault.encrypt(id,endpoint,token));
                            runOnUiThread(()->{
                                if(isFinishing()||isDestroyed())return;
                                secret.setText("");
                                if(!save(saved)){error.setTextColor(RED);error.setText("Cannot save workspace.");enable(dialog);return;}
                                dialog.dismiss();showWorkspaces("");
                                if("pending".equals(state))showPending(saved);else openProject(saved);
                            });
                        }catch(Exception ex){
                            String explanation=explain(ex,endpoint);
                            runOnUiThread(()->{if(isFinishing()||isDestroyed())return;error.setTextColor(RED);error.setText(explanation);enable(dialog);});
                        }
                    });
                }catch(Exception ex){error.setTextColor(RED);error.setText(ex.getMessage());}
            });
        });dialog.show();
    }

    private void enable(AlertDialog dialog) {
        dialog.setCancelable(true);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(true);
    }
    private boolean save(JSONObject item) {
        JSONArray updated = new JSONArray();
        String id = item.optString("id");
        updated.put(item);
        for (int i = 0; i < entries.length(); i++) {
            JSONObject other = entries.optJSONObject(i);
            if (other != null && !id.equals(other.optString("id"))) updated.put(other);
        }
        if (!prefs.edit().putString("entries", updated.toString()).commit()) return false;
        entries = updated; return true;
    }
    private void remove(String id) {
        locationChecks.remove(id);
        JSONArray next = new JSONArray();
        for (int i=0;i<entries.length();i++) {
            JSONObject item=entries.optJSONObject(i);
            if(item!=null&&!id.equals(item.optString("id"))) next.put(item);
        }
        if (prefs.edit().putString("entries",next.toString()).commit()) entries=next;
    }
    private String explain(Exception error, Endpoint endpoint) {
        if (error instanceof javax.net.ssl.SSLException) return "TLS certificate verification failed. Check the server certificate and address.";
        if (error instanceof java.net.ConnectException || error instanceof java.net.SocketTimeoutException
                || error instanceof java.net.UnknownHostException) {
            return endpoint.local ? "Phone Linux engine is not reachable. Start local Linux from This phone."
                                  : "Remote engine is unreachable. Check the HTTPS address and connection.";
        }
        if (error instanceof IOException || error instanceof IllegalArgumentException) {
            String text = error.getMessage();
            // Only return our known static messages, never a network/library exception which may mention credentials.
            if (text != null && (text.startsWith("Server returned HTTP ") || text.startsWith("Authorization rejected.")
                || text.equals("This endpoint is not a compatible AccordCode server.")
                || text.equals("Server response is too large.") || text.equals("Device is not authorized.")
                || text.equals("Remote administrator tokens are not accepted. Pair this device instead.")
                || text.equals("Missing or invalid server token.") || text.equals("Server token must be printable ASCII without spaces."))) return text;
        }
        return "Connection or saved credential failed. Check the engine, then edit or reconnect the workspace.";
    }

    private void setStatus(String value, int color) {
        if (status != null) { status.setVisibility(value.isEmpty()?View.GONE:View.VISIBLE);status.setTextColor(color);status.setText(value); }
    }
    private void openProject(JSONObject item){
        if(busy)return;
        final String id=item.optString("id");
        if(EmbeddedLinux.LOCAL_ID.equals(id)){showLinuxHelp();return;}
        busy=true;setStatus("Checking authorization…",MUTED);final int epoch=generation,settingsRequest=settingsEpoch;
        worker.execute(()->{try{
            Endpoint endpoint=Endpoint.parse(item.getString("origin"));ApiClient api=new ApiClient(endpoint);api.verifyServer();
            String token=Vault.decrypt(id,endpoint,item.getJSONObject("token"));JSONObject me=api.get("/devices/me",token);
            String state=me.optString("status"),role=me.optString("role");
            if(!ConnectionPolicy.supportsRole(ConnectionPolicy.paired(endpoint.origin,item.optString("role")),endpoint,role)||!("approved".equals(state)||"pending".equals(state)))throw new IOException("Device is not authorized.");
            runOnUiThread(()->{if(activityDead||epoch!=generation||settingsRequest!=settingsEpoch){busy=false;return;}busy=false;
                try{item.put("status",state).put("role",role).put("device_id",me.optString("device_id"));save(item);}catch(Exception ignored){}
                showWorkspaces("pending".equals(state)?"Waiting for host approval.":"Paired location saved. Select it from a conversation.");
                if("pending".equals(state))showPending(item);else checkExecutionLocation(id,false,()->{
                    LocationCheck result=locationChecks.get(id);if(settingsPage!=null&&result!=null)setStatus(result.status,result.available?MUTED:RED);
                });
            });
        }catch(Exception e){runOnUiThread(()->{if(activityDead||epoch!=generation||settingsRequest!=settingsEpoch){busy=false;return;}busy=false;setStatus("Could not verify the paired location. Check the host and approval.",RED);});}});
    }
    private LinearLayout settingsPage;
    private FrameLayout settingsOverlay;
    private Runnable settingsBack;
    private int settingsEpoch;
    private boolean settingsSecure;

    private boolean ownsLocalEngine(Endpoint endpoint,String token){
        return endpoint!=null&&ConnectionPolicy.LOCAL_ORIGIN.equals(endpoint.origin)&&vm!=null&&vm.ready&&!vm.stopping&&token!=null&&token.equals(vm.token);
    }
    private boolean canManageHarnesses(Endpoint endpoint,String token){return !activityDead&&ownsLocalEngine(endpoint,token);}
    private void clearSettingsPage(boolean refresh){
        settingsEpoch++;
        if(harnessTerminal!=null){harnessTerminal.close();harnessTerminal=null;}
        if(settingsSecure){getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);settingsSecure=false;}
        if(settingsPage!=null){
            android.view.inputmethod.InputMethodManager ime=(android.view.inputmethod.InputMethodManager)getSystemService(INPUT_METHOD_SERVICE);
            if(ime!=null&&settingsPage.getWindowToken()!=null)try{ime.hideSoftInputFromWindow(settingsPage.getWindowToken(),0);}catch(RuntimeException ignored){}
            if(settingsOverlay!=null){
                if(settingsOverlay.getParent() instanceof ViewGroup)((ViewGroup)settingsOverlay.getParent()).removeView(settingsOverlay);
                settingsOverlay=null;
            }else if(settingsPage.getParent() instanceof ViewGroup)((ViewGroup)settingsPage.getParent()).removeView(settingsPage);
            settingsPage=null;settingsBack=null;
            if(root!=null)root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_AUTO);
            syncBack();
        }
        if(refresh&&phoneChatActive&&phoneChat!=null)phoneChat.resume();
    }
    private LinearLayout settingsScreen(String title,Runnable back,boolean secure){
        clearSettingsPage(false);
        settingsPage=column();settingsPage.setBackgroundColor(BG);settingsPage.setClickable(true);
        settingsPage.setFocusableInTouchMode(true);settingsPage.setElevation(dp(8));settingsBack=back;
        if(secure){getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);settingsSecure=true;}
        root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        boolean rootSheet="Settings".equals(title)&&!secure&&getResources().getConfiguration().screenWidthDp<760;
        if(rootSheet){
            settingsOverlay=new FrameLayout(this);
            settingsOverlay.setBackgroundColor(0x76000000);
            settingsOverlay.setOnClickListener(v->{if(settingsBack!=null)settingsBack.run();});
            android.graphics.drawable.GradientDrawable surface=new android.graphics.drawable.GradientDrawable();
            surface.setColor(PANEL);float radius=dp(10);
            surface.setCornerRadii(new float[]{radius,radius,radius,radius,0,0,0,0});
            settingsPage.setBackground(surface);
            // Measure against the overlay's usable rectangle on every pass, including
            // inset-only changes that do not resize the window (IME, taskbar, cutout).
            FrameLayout panel=new FrameLayout(this){
                @Override protected void onMeasure(int widthSpec,int heightSpec){
                    int available=View.MeasureSpec.getSize(heightSpec);
                    if(getChildCount()>0)getChildAt(0).getLayoutParams().height=MobileUiPolicy.sheetHeight(available,dp(280));
                    super.onMeasure(widthSpec,heightSpec);
                }
            };
            settingsOverlay.addView(panel,new FrameLayout.LayoutParams(-1,-1));
            panel.addView(settingsPage,new FrameLayout.LayoutParams(-1,-2,Gravity.BOTTOM));
            addContentView(settingsOverlay,new ViewGroup.LayoutParams(-1,-1));
            LinearLayout handleRow=row();handleRow.setGravity(Gravity.CENTER);
            View handle=new View(this);handle.setBackground(shape(MUTED,3));
            handleRow.addView(handle,new LinearLayout.LayoutParams(dp(30),dp(4)));
            settingsPage.addView(handleRow,fill(20));
        }else addContentView(settingsPage,new ViewGroup.LayoutParams(-1,-1));
        fitInsets(rootSheet?settingsOverlay:settingsPage);syncBack();
        LinearLayout bar=row();bar.setPadding(dp(4),0,dp(14),0);
        if(rootSheet){
            bar.setPadding(dp(14),0,dp(4),0);
            bar.addView(strong(title,17,TEXT),grow());
            bar.addView(iconButton("×","Close settings",v->{if(settingsBack!=null)settingsBack.run();}),new LinearLayout.LayoutParams(dp(48),dp(48)));
        }else{
            bar.addView(iconButton("‹","Back",v->{if(settingsBack!=null)settingsBack.run();}),new LinearLayout.LayoutParams(dp(48),dp(48)));
            bar.addView(strong(title,17,TEXT),grow());
        }
        if(!rootSheet)bar.setBackgroundColor(PANEL);settingsPage.addView(bar,fill(48));rule(settingsPage);
        LinearLayout body=column();body.setPadding(dp(12),dp(6),dp(12),dp(16));
        ScrollView scroller=new ScrollView(this);scroller.setFillViewport(false);scroller.setClipToPadding(false);scroller.addView(body,fill(-2));adaptiveBody(scroller,body,760);
        settingsPage.addView(scroller,new LinearLayout.LayoutParams(-1,0,1));
        if(!compatibilityUi && android.animation.ValueAnimator.areAnimatorsEnabled()){settingsPage.setAlpha(.85f);settingsPage.setTranslationY(dp(8));settingsPage.animate().alpha(1f).translationY(0).setDuration(150L).start();}
        settingsPage.requestFocus();
        return body;
    }
    private void settingsRow(LinearLayout body,String title,String subtitle,Runnable action){
        if(body.getChildCount()>0)seam(body,12);
        LinearLayout line=row();line.setPadding(dp(12),dp(8),dp(10),dp(8));line.setMinimumHeight(dp(48));
        line.setBackground(buttonBg(Color.TRANSPARENT,0));
        LinearLayout words=column();words.addView(strong(title,15,TEXT));
        if(!subtitle.isEmpty()){spacer(words,3);TextView info=label(subtitle,13,MUTED);words.addView(info);}
        line.addView(words,grow());
        line.addView(label("›",20,MUTED));line.setClickable(true);line.setFocusable(true);line.setContentDescription(subtitle.isEmpty()?title:title+", "+subtitle);
        line.setOnClickListener(v->action.run());body.addView(line,fill(-2));
    }
    private void showSettings(Endpoint endpoint,String token,String details,Runnable refresh){
        LinearLayout body=settingsScreen("Settings",()->clearSettingsPage(true),false);
        sectionLabel(body,"AI");LinearLayout chatGroup=group(body);
        settingsRow(chatGroup,"Model providers","One shared model configuration and chat history",this::showPhoneChatProviders);
        sectionLabel(body,"Execution");LinearLayout workspaceGroup=group(body);
        settingsRow(workspaceGroup,"Execution locations","Manage paired PC / VPS and this phone",()->showWorkspaces(""));
        boolean providers=canManageHarnesses(endpoint,token);
        settingsRow(workspaceGroup,"Linux harness management",providers?"Codex · Claude Code · OpenCode":"Requires local Debian",()->{
            if(canManageHarnesses(endpoint,token))showHarnesses(endpoint,token,()->showSettings(endpoint,token,details,refresh));
            else {clearSettingsPage(true);showLinuxHelp();}
        });
        sectionLabel(body,"This phone");LinearLayout runtimeGroup=group(body);
        settingsRow(runtimeGroup,"Linux runtime",vm.ready?"Running":vm.installed()?"Installed":"Not installed",()->{clearSettingsPage(true);showLinuxHelp();});
        settingsRow(runtimeGroup,"Linux memory",memoryLabel(vm.memorySetting()),()->showMemorySettings(()->showSettings(endpoint,token,details,refresh)));
        settingsRow(runtimeGroup,"Tool access",vm.fullAccessSetting()?"Full · guest only":"Restricted",()->showToolAccessSettings(()->showSettings(endpoint,token,details,refresh)));
        sectionLabel(body,"Appearance");LinearLayout appearance=group(body);
        String preference=StartupPrefs.theme(prefs.getAll());
        settingsRow(appearance,"Theme",preference.equals("dark")?"Dark":preference.equals("light")?"Light":"System",()->{
            String[] values={"system","light","dark"};String[] titles={"Use system theme","Light","Dark"};int selected=preference.equals("light")?1:preference.equals("dark")?2:0;
            new AlertDialog.Builder(this).setTitle("Theme").setSingleChoiceItems(titles,selected,(dialog,index)->{
                dialog.dismiss();if(values[index].equals(preference))return;
                prefs.edit().putString("android_theme",values[index]).apply();clearSettingsPage(false);recreate();
            }).setNegativeButton("Cancel",null).show();
        });
        sectionLabel(body,"App");LinearLayout appGroup=group(body);
        settingsRow(appGroup,"Check for updates","AccordCode "+appIdentity(),()->checkUpdates(true));
        if(compatibilityUi)settingsRow(appGroup,"Restore normal appearance","Turn off temporary compatibility mode",()->{prefs.edit().remove("startup_compatibility_ui").apply();clearSettingsPage(false);recreate();});
        Switch daily=new Switch(this);daily.setText("Daily update check");daily.setTextColor(TEXT);daily.setTextSize(15);
        daily.setPadding(dp(12),dp(8),dp(12),dp(8));daily.setChecked(StartupPrefs.bool(prefs.getAll(),"daily_update_check",true));
        daily.setOnCheckedChangeListener((v,checked)->prefs.edit().putBoolean("daily_update_check",checked).apply());
        seam(appGroup,12);daily.setMinimumHeight(dp(48));appGroup.addView(daily,fill(-2));
    }
    private void showToolAccessSettings(Runnable refresh){
        if(vm.busy||vm.ready||vm.stopping){
            new AlertDialog.Builder(this).setTitle("Stop Linux first")
                .setMessage("Tool access applies on the next Linux start.")
                .setNegativeButton("Cancel",null)
                .setPositiveButton("Stop Linux",(d,w)->new Thread(()->vm.stop(),"linux-stop-access").start()).show();
            return;
        }
        final boolean selected=vm.fullAccessSetting();
        new AlertDialog.Builder(this).setTitle("Tool access")
            .setSingleChoiceItems(new String[]{"Restricted","Full Linux access"},selected?1:0,(dialog,index)->{
                dialog.dismiss();
                if(index==0){
                    if(vm.setFullAccessSetting(false)&&refresh!=null)refresh.run();
                }else if(!selected){
                    new AlertDialog.Builder(this).setTitle("Enable full access?")
                        .setMessage("Agent can read and change guest files, run shell commands and use the network. Confirm mode still asks for risky actions. Root and sudo are blocked. Android files remain outside this Linux.")
                        .setNegativeButton("Cancel",null)
                        .setPositiveButton("Enable",(d,w)->{
                            if(vm.setFullAccessSetting(true)){if(refresh!=null)refresh.run();}
                            else Toast.makeText(this,"Stop Linux and try again.",Toast.LENGTH_SHORT).show();
                        }).show();
                }
            }).setNegativeButton("Cancel",null).show();
    }
    private String memoryLabel(int mib){
        return mib==0?"Automatic":mib>=1024&&mib%1024==0?(mib/1024)+" GiB":mib+" MiB";
    }
    private void showMemorySettings(Runnable back){
        LinearLayout body=settingsScreen("Linux memory",back,false);
        int selected=vm.memorySetting(),max=vm.maximumSafeMemory();
        TextView budget=label("Available budget · "+max+" MiB",14,MUTED);body.addView(budget);spacer(body,6);
        body.addView(label("Android memory is reserved automatically.",13,MUTED));spacer(body,10);
        body.addView(label("Claude Code: 2 GiB experimental · 4 GiB recommended.",13,MUTED));spacer(body,14);
        boolean locked=vm.busy||vm.ready||vm.stopping;
        if(locked){
            TextView notice=label("Stop Linux before changing its memory setting.",14,BLUE);body.addView(notice);spacer(body,8);
            body.addView(button("Open Linux runtime",false,v->{clearSettingsPage(true);showLinuxHelp();}),fill(48));spacer(body,14);
        }
        sectionLabel(body,"GUEST MEMORY");
        java.util.LinkedHashSet<Integer> choices=new java.util.LinkedHashSet<>();choices.add(0);
        for(int option:vm.memoryChoices())if(option>0)choices.add(option);
        if(!choices.contains(selected)){
            TextView unavailable=label("Saved choice: "+memoryLabel(selected)+" · not safe right now",13,RED);body.addView(unavailable);spacer(body,6);
        }
        for(int option:choices){
            RadioButton radio=new RadioButton(this);radio.setText(option==0?"Automatic (default)":memoryLabel(option)+(option>=4096?"  ·  Claude recommended":option>=2048?"  ·  Claude experimental":""));
            radio.setTextColor(TEXT);radio.setTextSize(15);radio.setButtonTintList(ColorStateList.valueOf(BLUE));radio.setChecked(option==selected);radio.setPadding(dp(8),dp(6),dp(8),dp(6));radio.setEnabled(!locked);
            body.addView(radio,fill(52));radio.setOnClickListener(v->{
                if(option==selected){radio.setChecked(true);return;}
                if(vm.setMemorySetting(option)){Toast.makeText(this,"Memory saved for next Linux start.",Toast.LENGTH_SHORT).show();}
                else Toast.makeText(this,"Memory setting could not be changed safely. Stop Linux or choose a lower amount.",Toast.LENGTH_LONG).show();
                showMemorySettings(back);
            });
        }
        spacer(body,8);body.addView(label("Only safe choices are shown. Linux does not restart automatically.",12,MUTED));
    }

    private void providerNotice(TextView info,String text,boolean error){
        info.setText(text);info.setTextColor(error?RED:GREEN);info.setVisibility(text.isEmpty()?View.GONE:View.VISIBLE);
    }
    private final ExecutorService harnessWorker=Executors.newSingleThreadExecutor();
    private HarnessTerminal harnessTerminal;
    private void showHarnesses(Endpoint endpoint,String token,Runnable back){
        if(!canManageHarnesses(endpoint,token)){clearSettingsPage(true);showLinuxHelp();return;}
        LinearLayout body=settingsScreen("Harnesses",back,false);int request=settingsEpoch;
        body.addView(label("Optional native clients inside your private Linux workspace.",13,MUTED));spacer(body,8);
        TextView info=label("Loading…",13,MUTED);info.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);body.addView(info);
        LinearLayout list=column();body.addView(list,fill(-2));
        harnessWorker.execute(()->{
            JSONArray profiles=null;String error="";
            try{
                if(!canManageHarnesses(endpoint,token))throw new IOException();
                profiles=new HarnessApi(endpoint,token).status();
            }catch(Exception ex){
                error="Harnesses unavailable. Update the Linux engine or retry.";
            }
            final JSONArray data=profiles;final String failure=error;
            runOnUiThread(()->{
                if(request!=settingsEpoch||isFinishing()||isDestroyed())return;
                if(data==null){providerNotice(info,failure,true);body.addView(button("Retry",false,v->showHarnesses(endpoint,token,back)),fill(48));return;}
                info.setVisibility(View.GONE);
                for(int i=0;i<data.length();i++){
                    JSONObject item=data.optJSONObject(i);if(item==null)continue;
                    try{addHarnessRow(list,item,endpoint,token,back,request);}catch(IllegalArgumentException ignored){}
                }
            });
        });
    }
    private void addHarnessRow(LinearLayout list,JSONObject item,Endpoint endpoint,String token,Runnable back,int request){
        String client=HarnessPolicy.client(item.optString("client")),title=HarnessPolicy.name(client),state=item.optString("state");
        String version=item.optString("version");boolean managed=state.equals("managed"),external=state.equals("external");
        boolean memoryOk=item.optBoolean("memory_ok",false);
        boolean canLaunch=item.optBoolean("launch_ready",false)&&managed&&memoryOk;
        LinearLayout card=column();card.setBackground(shape(PANEL,9));pad(card,12);spacer(list,8);list.addView(card,fill(-2));
        LinearLayout heading=row();heading.addView(strong(title,15,TEXT),grow());
        TextView badge=label(managed?"Installed":external?"External":"Not installed",12,managed?GREEN:MUTED);heading.addView(badge);card.addView(heading);spacer(card,4);
        if(!version.isEmpty())card.addView(label("Version "+version,12,MUTED));
        String provenance=item.optString("provenance");if(!provenance.isEmpty()&&managed)card.addView(label(provenance,12,MUTED));
        if(!memoryOk){int required=item.optInt("minimum_guest_mib",0);card.addView(label(required>0?"Requires "+required+" MiB guest RAM":"Guest RAM requirement unavailable",13,RED));
            spacer(card,6);card.addView(button("Linux memory settings",false,v->showMemorySettings(()->showHarnesses(endpoint,token,back))),fill(48));}

        TextView progress=label("",13,MUTED);progress.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);card.addView(progress,fill(-2));progress.setVisibility(View.GONE);
        if(external){card.addView(label("Installed outside AccordCode; manage in your own Linux terminal.",12,MUTED));
            if(vm.harnessJobs.uncertain(token,client))showUncertainHarnessStart(endpoint,token,client,back,card,progress,request);return;}
        if(!managed&&!state.equals("not_installed")){card.addView(label("Client status unavailable.",12,MUTED));return;}
        LinearLayout actions=row();spacer(card,8);card.addView(actions,fill(-2));
        if(canLaunch){
            Button run=button("Open",true,v->showHarnessTerminal(endpoint,token,client,"run",back));
            Button login=button("Sign in",false,v->showHarnessTerminal(endpoint,token,client,"login",back));
            actions.addView(run,new LinearLayout.LayoutParams(0,dp(48),1));actions.addView(new View(this),new LinearLayout.LayoutParams(dp(6),1));
            actions.addView(login,new LinearLayout.LayoutParams(0,dp(48),1));
        }
        String verb=managed?"Update":"Install";
        Button install=button(verb,!managed,v->{
            new AlertDialog.Builder(this).setTitle(verb+" "+title+"?")
                .setMessage("Download: — (not reported)\nRequired free guest storage: 2 GiB\nSign in separately after installation.")
                .setNegativeButton("Cancel",null).setPositiveButton(verb,(d,w)->startHarnessJob(endpoint,token,client,managed?"update":"install",back,progress,card,request))
                .show();
        });
        if(!external){
            if(canLaunch){spacer(card,6);card.addView(install,fill(48));}
            else actions.addView(install,new LinearLayout.LayoutParams(-1,dp(48)));
        }
        if(!vm.harnessJobs.available(token)){
            install.setEnabled(false);progress.setVisibility(View.VISIBLE);
            providerNotice(progress,"Installer journal unavailable. No install or update can be sent.",true);return;
        }
        String existing=vm.harnessJobs.get(token,client);
        if(existing!=null){setHarnessEnabled(card,false);attachHarnessJob(endpoint,token,client,existing,back,progress,card,request);}
        else if(vm.harnessJobs.starting(token,client))waitForHarnessStart(endpoint,token,client,back,progress,card,request);
        else if(vm.harnessJobs.uncertain(token,client))showUncertainHarnessStart(endpoint,token,client,back,card,progress,request);
    }
    private void showUncertainHarnessStart(Endpoint endpoint,String token,String client,Runnable back,LinearLayout card,TextView progress,int request){
        setHarnessEnabled(card,false);progress.setVisibility(View.VISIBLE);
        HarnessJobs.Entry entry=vm.harnessJobs.pending(token,client);
        if(entry==null){providerNotice(progress,"Installer state unavailable. No request sent.",true);return;}
        providerNotice(progress,"Previous "+entry.action+" outcome unknown. No request was repeated.",true);
        Button review=button("Review previous request",false,v->{});card.addView(review,fill(48));
        review.setOnClickListener(v->{
            review.setEnabled(false);
            harnessWorker.execute(()->{
                String state=null;
                try{
                    if(!canManageHarnesses(endpoint,token))throw new IOException();
                    state=new HarnessApi(endpoint,token).observe(client);
                }catch(Exception ignored){state=null;}
                final String observed=state;
                runOnUiThread(()->{
                    if(request!=settingsEpoch||isDestroyed()||!canManageHarnesses(endpoint,token))return;
                    review.setEnabled(true);
                    if(observed==null){providerNotice(progress,"Could not verify current Linux status. Request remains blocked.",true);return;}
                    String display="managed".equals(observed)?"installed":"external".equals(observed)?"externally installed":"not installed";
                    if(!vm.harnessJobs.prior(token,entry)){
                        providerNotice(progress,"Linux reports "+display+". Without a job receipt this does not prove the worker stopped. "
                            +"To review again, explicitly stop and start Linux. No request was sent.",true);return;
                    }
                    new AlertDialog.Builder(this).setTitle("Reconcile previous "+entry.action+"?")
                        .setMessage(HarnessPolicy.name(client)+" is "+display+" in the newly verified Linux session. "
                            +"Acknowledge this status to close the old request. Nothing will be installed or retried.")
                        .setNegativeButton("Keep blocked",null).setPositiveButton("Acknowledge status",(d,w)->{
                            if(request!=settingsEpoch||!canManageHarnesses(endpoint,token))return;
                            review.setEnabled(false);
                            harnessWorker.execute(()->{
                                boolean ok=canManageHarnesses(endpoint,token)&&vm.harnessJobs.acknowledge(token,entry,observed);
                                runOnUiThread(()->{if(request!=settingsEpoch||isDestroyed())return;
                                    if(ok)showHarnesses(endpoint,token,back);else providerNotice(progress,"Could not reconcile. No request sent.",true);});
                            });
                        }).show();
                });
            });
        });
    }
    private void waitForHarnessStart(Endpoint endpoint,String token,String client,Runnable back,TextView progress,LinearLayout card,int request){
        if(request!=settingsEpoch||activityDead||isFinishing()||isDestroyed())return;
        setHarnessEnabled(card,false);progress.setVisibility(View.VISIBLE);progress.setText("Starting…");
        ui.postDelayed(()->{
            if(request!=settingsEpoch||activityDead||isFinishing()||isDestroyed())return;
            String job=vm.harnessJobs.get(token,client);
            if(job!=null)attachHarnessJob(endpoint,token,client,job,back,progress,card,request);
            else if(vm.harnessJobs.starting(token,client))waitForHarnessStart(endpoint,token,client,back,progress,card,request);
            else if(vm.harnessJobs.uncertain(token,client))showUncertainHarnessStart(endpoint,token,client,back,card,progress,request);
            else showHarnesses(endpoint,token,back);
        },500);
    }
    private void setHarnessEnabled(View view,boolean enabled){
        if(view instanceof Button)view.setEnabled(enabled);
        if(view instanceof ViewGroup){ViewGroup group=(ViewGroup)view;for(int i=0;i<group.getChildCount();i++)setHarnessEnabled(group.getChildAt(i),enabled);}
    }
    private void startHarnessJob(Endpoint endpoint,String token,String client,String action,Runnable back,TextView progress,LinearLayout card,int request){
        if(request!=settingsEpoch||activityDead||isFinishing()||isDestroyed()||!canManageHarnesses(endpoint,token))return;
        setHarnessEnabled(card,false);progress.setVisibility(View.VISIBLE);progress.setTextColor(MUTED);progress.setText("Starting…");
        harnessWorker.execute(()->{
            vm.harnessJobs.submit(token,client,action,()->canManageHarnesses(endpoint,token),
                ()->new HarnessApi(endpoint,token).install(client,action));
            runOnUiThread(()->{
                if(request!=settingsEpoch||activityDead||isDestroyed())return;
                showHarnesses(endpoint,token,back); // GET only; never retry the POST, even on ambiguous storage errors
            });
        });
    }
    private void attachHarnessJob(Endpoint endpoint,String token,String client,String id,Runnable back,TextView progress,LinearLayout card,int request){
        Button cancel=button("Cancel download",false,v->{});
        spacer(card,8);card.addView(cancel,fill(48));
        cancel.setOnClickListener(v->{
            cancel.setEnabled(false);progress.setText("Cancelling…");
            harnessWorker.execute(()->{
                boolean cancelled=false;try{if(canManageHarnesses(endpoint,token)){new HarnessApi(endpoint,token).cancelJob(id);cancelled=true;}}catch(Exception ignored){}
                final boolean result=cancelled;
                runOnUiThread(()->{
                    if(request!=settingsEpoch||isDestroyed())return;
                    if(!result){cancel.setEnabled(true);providerNotice(progress,"Unable to cancel. Check Linux and retry.",true);}
                });
            });
        });
        progress.setVisibility(View.VISIBLE);progress.setTextColor(MUTED);progress.setText("Installing or updating…");
        pollHarnessJob(endpoint,token,client,id,back,progress,card,cancel,request);
    }
    private void pollHarnessJob(Endpoint endpoint,String token,String client,String id,Runnable back,TextView progress,LinearLayout card,Button cancel,int request){
        if(request!=settingsEpoch||activityDead||isFinishing()||isDestroyed())return;
        harnessWorker.execute(()->{
            JSONObject result=null;boolean missing=false;
            try{if(canManageHarnesses(endpoint,token))result=new HarnessApi(endpoint,token).job(id);}
            catch(ApiClient.HttpFailure failure){missing=failure.status==404;}
            catch(Exception ignored){}
            final JSONObject status=result;final boolean gone=missing;
            if(gone)vm.harnessJobs.terminal(token,client,id,true); // missing is not proof of failure
            runOnUiThread(()->{
                if(request!=settingsEpoch||activityDead||isDestroyed())return;
                if(gone){
                    // Return to explicit reconciliation. Never treat a missing receipt as permission to resend.
                    showHarnesses(endpoint,token,back);return;
                }
                if(status==null){
                    if(!canManageHarnesses(endpoint,token)){providerNotice(progress,"Linux disconnected. Reopen Harnesses after reconnecting.",true);return;}
                    providerNotice(progress,"Cannot check progress. Retrying…",true);
                    ui.postDelayed(()->pollHarnessJob(endpoint,token,client,id,back,progress,card,cancel,request),5000);
                    return;
                }
                String state=status.optString("state");
                if("running".equals(state)&&id.equals(status.optString("id"))){
                    if(cancel.isEnabled()){progress.setTextColor(MUTED);progress.setText(status.optString("progress","Installing or updating…"));}else progress.setText("Cancelling…");
                    ui.postDelayed(()->pollHarnessJob(endpoint,token,client,id,back,progress,card,cancel,request),1800);
                }else if(("done".equals(state)||"error".equals(state))&&id.equals(status.optString("id"))){
                    // File I/O is off the UI thread, and only the expected receipt can retire this record.
                    harnessWorker.execute(()->{
                        boolean cleared=canManageHarnesses(endpoint,token)&&vm.harnessJobs.terminal(token,client,id,false);
                        runOnUiThread(()->{
                            if(request!=settingsEpoch||isDestroyed()||!canManageHarnesses(endpoint,token))return;
                            if(!cleared){showHarnesses(endpoint,token,back);return;}
                            if("done".equals(state)){Toast.makeText(this,HarnessPolicy.name(client)+" ready",Toast.LENGTH_SHORT).show();showHarnesses(endpoint,token,back);}
                            else{cancel.setVisibility(View.GONE);providerNotice(progress,status.optString("progress","Installation failed or was cancelled."),true);setHarnessEnabled(card,true);}
                        });
                    });
                }else{cancel.setEnabled(false);providerNotice(progress,"Invalid job receipt. Request remains blocked.",true);}
            });
        });
    }
    private void showHarnessTerminal(Endpoint endpoint,String token,String client,String action,Runnable back){
        if(!canManageHarnesses(endpoint,token)){clearSettingsPage(true);showLinuxHelp();return;}
        Runnable close=()->showHarnesses(endpoint,token,back);
        LinearLayout body=settingsScreen(HarnessPolicy.name(client),()->{},true);
        // Replace the normal scrollable settings content with a terminal occupying
        // the entire remaining height. IME adjustResize keeps it above the keyboard.
        View pageScroll=(View)body.getParent();if(pageScroll instanceof android.widget.ScrollView){settingsPage.removeView(pageScroll);}
        else {View last=settingsPage.getChildAt(settingsPage.getChildCount()-1);settingsPage.removeView(last);}
        TextView info=label("Starting "+action+"…",12,MUTED);info.setPadding(dp(12),0,dp(12),dp(5));info.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);settingsPage.addView(info,fill(-2));
        HarnessTerminal terminal=new HarnessTerminal(this,endpoint,token,client,action,lightTheme,(text,error)->{if(settingsPage!=null){info.setText(text);info.setTextColor(error?RED:MUTED);}});
        harnessTerminal=terminal;
        if("login".equals(action)){
            TextView hint=label("Use the vendor's login prompt. Copy a printed sign-in URL to your browser if needed.",12,MUTED);
            hint.setPadding(dp(12),0,dp(12),dp(5));settingsPage.addView(hint,fill(-2));
        }
        settingsPage.addView(terminal.view(),new LinearLayout.LayoutParams(-1,0,1));
        LinearLayout shortcuts=row();shortcuts.setPadding(dp(6),dp(3),dp(6),dp(3));shortcuts.setBackgroundColor(PANEL);
        HorizontalScrollView horizontal=new HorizontalScrollView(this);horizontal.setHorizontalScrollBarEnabled(false);horizontal.addView(shortcuts,new ViewGroup.LayoutParams(-2,-2));
        String[] names={"Esc","Tab","Ctrl+C","↑","↓","←","→","Enter"};
        String[] codes={"\u001b","\t","\u0003","\u001b[A","\u001b[B","\u001b[D","\u001b[C","\r"};
        for(int i=0;i<names.length;i++){final String code=codes[i];Button key=button(names[i],false,v->terminal.sendKey(code));LinearLayout.LayoutParams params=new LinearLayout.LayoutParams(-2,dp(48));params.setMargins(0,0,dp(4),0);shortcuts.addView(key,params);}
        Button select=button("Select output",false,v->terminal.selectOutput());shortcuts.addView(select,new LinearLayout.LayoutParams(-2,dp(48)));
        Button copy=button("Copy selection",false,v->terminal.copySelection(this));shortcuts.addView(copy,new LinearLayout.LayoutParams(-2,dp(48)));
        settingsPage.addView(horizontal,fill(-2));
        settingsBack=()->{
            if(!terminal.running()){close.run();return;}
            new AlertDialog.Builder(this).setTitle("Close terminal?")
                .setMessage("This ends the native client process, not the Linux workspace.")
                .setNegativeButton("Keep open",null).setPositiveButton("Close",(d,w)->close.run()).show();
        };
    }

    private void showPending(JSONObject item) {
        LinearLayout content=column();content.setPadding(dp(18),dp(12),dp(18),dp(8));
        content.addView(strong(item.optString("name","Phone"),16,TEXT));spacer(content,6);
        content.addView(label("Approve this device on the PC/VPS. File access is a separate choice.",13,MUTED));spacer(content,8);
        content.addView(label("Device · "+item.optString("device_id"),12,MUTED));spacer(content,8);
        TextView info=label("Waiting for approval…",13,BLUE);info.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);content.addView(info);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle("Waiting for device approval").setView(content)
            .setPositiveButton("Check now",null).setNegativeButton("Later",null).create();
        final boolean[] checking={false};
        final int[] attempts={0};
        final Runnable[] poll={null};
        poll[0]=()->{
            if(!dialog.isShowing()||isFinishing()||isDestroyed()||checking[0])return;
            checking[0]=true;attempts[0]++;
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
            info.setTextColor(MUTED);info.setText("Checking approval…");
            worker.execute(()->{
                try{
                    Endpoint endpoint=Endpoint.parse(item.getString("origin"));
                    ApiClient api=new ApiClient(endpoint);String token=Vault.decrypt(item.getString("id"),endpoint,item.getJSONObject("token"));
                    JSONObject me=api.get("/devices/me",token);String state=me.optString("status");
                    if(!"device".equals(me.optString("role")))throw new IOException("Device is not authorized.");
                    runOnUiThread(()->{
                        if(!dialog.isShowing()||isFinishing()||isDestroyed())return;
                        checking[0]=false;dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                        if("approved".equals(state)){dialog.dismiss();openProject(item);return;}
                        if(!"pending".equals(state)){info.setTextColor(RED);info.setText("Approval expired or was revoked. Pair again.");return;}
                        info.setTextColor(BLUE);info.setText(attempts[0]<15?"Still waiting for approval…":"Still pending. Check now after approving.");
                        if(attempts[0]<15)ui.postDelayed(poll[0],4000);
                    });
                }catch(Exception ex){
                    runOnUiThread(()->{if(dialog.isShowing()){checking[0]=false;dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);info.setTextColor(RED);info.setText("Cannot check approval. Verify the engine, or pair again if access was revoked.");}});
                }
            });
        };
        dialog.setOnShowListener(d->{dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->{ui.removeCallbacks(poll[0]);poll[0].run();});ui.postDelayed(poll[0],2500);});
        dialog.setOnDismissListener(d->ui.removeCallbacks(poll[0]));dialog.show();
    }

    @Override protected void onActivityResult(int code,int result,Intent data){
        super.onActivityResult(code,result,data);
        if(code==PhoneChatUi.PICK_TEXT&&phoneChat!=null)phoneChat.onAttachment(result==RESULT_OK&&data!=null?data.getData():null);
    }

    private String appVersion(){
        try{return getPackageManager().getPackageInfo(getPackageName(),0).versionName;}
        catch(Exception ignored){return "unknown";}
    }
    private void showAppMenu(){
        if(phoneChatActive&&phoneChat!=null)phoneChat.hide();
        showSettings(Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN),vm.ready?vm.token:null,"",null);
    }
    private void checkUpdates(boolean manual){
        if(updateChecking){if(manual){updateManualRequested=true;Toast.makeText(this,"Checking GitHub releases…",Toast.LENGTH_SHORT).show();}return;}
        updateChecking=true; updateManualRequested=manual;
        if(manual)Toast.makeText(this,"Checking official Android releases…",Toast.LENGTH_SHORT).show();
        updateWorker.execute(()->{
            Updates.Release latest=null; boolean success=false;
            try{
                int flags=android.os.Build.VERSION.SDK_INT>=28?PackageManager.GET_SIGNING_CERTIFICATES:PackageManager.GET_SIGNATURES;
                android.content.pm.PackageInfo info=getPackageManager().getPackageInfo(getPackageName(),flags);
                android.content.pm.Signature[] signers=android.os.Build.VERSION.SDK_INT>=28?
                    info.signingInfo.getApkContentsSigners():info.signatures;
                if(signers==null||signers.length!=1)throw new IOException("Ambiguous installed signer");
                long code=android.os.Build.VERSION.SDK_INT>=28?info.getLongVersionCode():info.versionCode;
                latest=Updates.findLatest(getPackageName(),Updates.fingerprint(signers[0].toByteArray()),code,info.versionName);
                success=true;
            }catch(Exception ignored){}
            final Updates.Release release=latest;final boolean verified=success;
            runOnUiThread(()->{
                if(isFinishing()||isDestroyed())return;
                updateChecking=false;boolean showDialog=updateManualRequested;updateManualRequested=false;
                ReleaseVersion installed=ReleaseVersion.parse(appVersion());
                if(verified)prefs.edit().putLong("last_update_check_ms",System.currentTimeMillis()).apply();
                availableUpdate=verified&&release!=null&&installed!=null&&release.code>installedCode()?release:null;
                if(showDialog){
                    if(!verified)new AlertDialog.Builder(this).setTitle("Update check unavailable")
                        .setMessage("No verified release metadata for this channel. Installed Android app: "+appIdentity()+". The Linux engine is updated separately.")
                        .setPositiveButton("Close",null).show();
                    else showUpdateResult(release);
                }else if(verified&&availableUpdate!=null&&!busy)setStatus("Android update available: "+availableUpdate.tag+". Open settings to review.",BLUE);
            });
        });
    }
    private long installedCode(){
        try{
            android.content.pm.PackageInfo info=getPackageManager().getPackageInfo(getPackageName(),0);
            return android.os.Build.VERSION.SDK_INT>=28?info.getLongVersionCode():info.versionCode;
        }catch(Exception e){return Long.MAX_VALUE;}
    }
    private String appIdentity(){
        long code=installedCode();
        return appVersion()+" · "+(code==Long.MAX_VALUE?"build unavailable":"build "+code);
    }
    private void showUpdateResult(Updates.Release release){
        ReleaseVersion installed=ReleaseVersion.parse(appVersion());
        boolean newer=release!=null&&installed!=null&&release.code>installedCode();
        String message="Installed Android app: "+appIdentity()+"\nLinux engine updates separately.\n\n";
        if(release==null)message+="No official Android APK was found in the recent GitHub releases. This is not an up-to-date result.";
        else if(installed==null)message+="Official Android release: "+release.tag+". Installed version could not be compared.";
        else message+=(newer?"Update available: ":"Newest official Android APK: ")+release.tag+" · build "+release.code+"\n"+release.asset+
            (release.digest.isEmpty()?"":"\nSigned APK digest: "+release.digest)+
            (newer?"\n\nYour browser will open the official release page. Android verifies the APK signature when updating. Nothing is installed automatically.":"");
        boolean localActive=vm.busy||vm.ready||vm.stopping;
        if(release!=null&&localActive)message+="\n\nStop local Linux before installing an APK update so Android cannot interrupt writes to its virtual disk.";
        AlertDialog.Builder dialog=new AlertDialog.Builder(this).setTitle(newer?"Android update available":"Android update check")
            .setMessage(message).setNegativeButton("Close",null);
        if(newer)dialog.setPositiveButton(localActive?"Stop Linux first":"Open official release",(d,w)->{
            // Recheck state in case Linux started after the dialog opened.
            if(vm.busy||vm.ready||vm.stopping){
                if(vm.stopping){Toast.makeText(this,"Linux is stopping. Check updates again when it has stopped.",Toast.LENGTH_LONG).show();return;}
                new AlertDialog.Builder(this).setTitle("Stop Linux before updating?")
                    .setMessage("This requests a graceful guest shutdown. Running local agent tasks will stop. When Linux has stopped, open Check updates again.")
                    .setNegativeButton("Cancel",null).setPositiveButton("Stop Linux",(stop,i)->new Thread(()->vm.stop(),"linux-before-update").start()).show();
                return;
            }
            // The release page and exact asset URL were verified against the official repository.
            try{startActivity(new Intent(Intent.ACTION_VIEW,Uri.parse(release.page)));}
            catch(ActivityNotFoundException e){Toast.makeText(this,"No browser available.",Toast.LENGTH_LONG).show();}
        });
        dialog.show();
    }

    private void showLinuxHelp(){
        if(linuxDialog!=null&&linuxDialog.isShowing())return;
        LinearLayout box=column();box.setPadding(dp(12),dp(8),dp(12),dp(10));
        LinearLayout identity=row();identity.addView(deviceGlyph(true),new LinearLayout.LayoutParams(dp(28),dp(28)));
        LinearLayout words=column();words.setPadding(dp(12),0,0,0);words.addView(strong("Debian Linux",18,TEXT));spacer(words,3);words.addView(label("ARM64 · This phone",13,MUTED));identity.addView(words,grow());box.addView(identity);
        if(vm.existingLegacy()){spacer(box,6);box.addView(label("Existing Linux disk preserved.",12,MUTED));}
        spacer(box,16);
        LinearLayout runtimeCard=column();runtimeCard.setBackground(shape(HIGH,8));pad(runtimeCard,12);
        linuxStatus=label(vm.available()?vm.displayStatus():"Linux unavailable on this device.",14,vm.available()?TEXT:RED);
        linuxStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);runtimeCard.addView(linuxStatus);
        if(!vm.installed()&&vm.available()){spacer(runtimeCard,8);runtimeCard.addView(label(vm.installSummary(),12,MUTED));}
        box.addView(runtimeCard);
        TextView independent=label("Chat remains available while Debian starts. Select Debian as an execution location in a conversation.",13,MUTED);box.addView(independent,fill(-2));
        Switch auto=new Switch(this);auto.setText("Start installed Linux when app opens");auto.setTextColor(TEXT);auto.setMinimumHeight(dp(48));auto.setChecked(vm.autoStartEnabled());auto.setEnabled(vm.available());
        auto.setOnCheckedChangeListener((v,checked)->vm.setAutoStartEnabled(checked));box.addView(auto,fill(-2));
        ProgressBar progress=new ProgressBar(this,null,android.R.attr.progressBarStyleHorizontal);progress.setMax(100);progress.setProgressTintList(ColorStateList.valueOf(BLUE));runtimeCard.addView(progress,fill(6));
        spacer(box,12);
        Button primary=button(vm.installed()?"Start Linux":"Install Linux",true,v->{});
        box.addView(primary,fill(48));spacer(box,6);
        Button stop=button("Stop Linux",false,v->new Thread(()->vm.stop(),"linux-stop-ui").start());box.addView(stop,fill(48));spacer(box,6);
        Button access=button("Tool access · "+(vm.fullAccessSetting()?"Full":"Restricted"),false,v->{
            if(linuxDialog!=null)linuxDialog.dismiss();
            showToolAccessSettings(()->showLinuxHelp());
        }); box.addView(access,fill(48)); spacer(box,6);
        LinearLayout tools=column();
        Button disclose=button("Runtime options  ›",false,v->{});box.addView(disclose,fill(-2));
        box.addView(tools,fill(-2));tools.setVisibility(View.GONE);
        disclose.setOnClickListener(v->{boolean open=tools.getVisibility()!=View.VISIBLE;tools.setVisibility(open?View.VISIBLE:View.GONE);disclose.setText(open?"Runtime options  ⌄":"Runtime options  ›");});
        Button repair=button("Repair Linux bootstrap",false,v->{});tools.addView(repair,fill(48));
        Button diagnostics=button("Copy Linux diagnostics",false,v->{
            ClipboardManager clip=(ClipboardManager)getSystemService(CLIPBOARD_SERVICE);
            if(clip!=null)clip.setPrimaryClip(ClipData.newPlainText("AccordCode Linux boot",vm.bootDiagnosticsText()));
        });tools.addView(diagnostics,fill(48));
        Button notificationSettings=button("Enable Linux notifications",false,v->openNotificationSettings());box.addView(notificationSettings,fill(48));spacer(box,6);
        TextView backgroundHint=label("Background activity restricted. Check Android battery settings if Linux stops.",13,MUTED);
        backgroundHint.setVisibility(View.GONE);box.addView(backgroundHint,fill(-2));
        Button powerSettings=button("Open Android app settings",false,v->openAppSettings());powerSettings.setVisibility(View.GONE);box.addView(powerSettings,fill(48));
        ScrollView runtimeScroll=new ScrollView(this);runtimeScroll.addView(box);
        AlertDialog dialog=new AlertDialog.Builder(this).setView(runtimeScroll).setNegativeButton("Close",null).create();
        linuxDialog=dialog;
        repair.setOnClickListener(v->new AlertDialog.Builder(this).setTitle("Repair Linux bootstrap?")
            .setMessage("Repair startup files. Projects, disk and keyring stay intact.")
            .setNegativeButton("Cancel",null).setPositiveButton("Repair & start",(d,w)->{if(vm.requestRepair()){startEmbedded();}}).show());
        primary.setOnClickListener(v->{
            if(vm.ready){dialog.dismiss();return;}
            if(vm.busy){new Thread(()->vm.stop()).start();return;}
            if(!vm.available())return;
            if(vm.installed()){startEmbedded();return;}
            new AlertDialog.Builder(this).setTitle("Install Linux?")
                .setMessage(vm.installSummary())
                .setNegativeButton("Cancel",null).setPositiveButton("Install",(d,w)->{startEmbedded();}).show();
        });
        final Runnable[] refresh={null};
        refresh[0]=()->{
            if(!dialog.isShowing()||isFinishing()||isDestroyed())return;
            linuxStatus.setText(vm.available()?vm.displayStatus():"Linux unavailable on this device.");
            progress.setVisibility((vm.busy||vm.stopping)?View.VISIBLE:View.GONE);progress.setIndeterminate(vm.percent<0);if(vm.percent>=0)progress.setProgress(vm.percent);
            primary.setEnabled(vm.available()&&!vm.stopping);primary.setText(vm.stopping?"Stopping…":vm.ready?"Ready · close":vm.busy?"Cancel / stop":vm.installed()?(vm.status.startsWith("Linux failed")||vm.status.startsWith("Android refused")?"Retry Linux":"Start Linux"):"Install Linux");
            stop.setVisibility(vm.ready?View.VISIBLE:View.GONE);stop.setEnabled(!vm.stopping);
            repair.setVisibility(vm.canRepair()?View.VISIBLE:View.GONE);
            diagnostics.setVisibility(vm.hasBootDiagnostics()?View.VISIBLE:View.GONE);disclose.setVisibility(vm.canRepair()||vm.hasBootDiagnostics()?View.VISIBLE:View.GONE);
            screenWake(dialog.getWindow(),screenForeground&&vm.setupActive());
            notificationSettings.setVisibility(notificationsEnabled()?View.GONE:View.VISIBLE);
            boolean restricted=backgroundRestricted();
            backgroundHint.setVisibility(restricted?View.VISIBLE:View.GONE);powerSettings.setVisibility(restricted?View.VISIBLE:View.GONE);
            if(auto.isChecked()!=vm.autoStartEnabled())auto.setChecked(vm.autoStartEnabled());
            ui.postDelayed(refresh[0],400);
        };
        dialog.setOnDismissListener(v->{ui.removeCallbacks(refresh[0]);if(linuxDialog==dialog){linuxDialog=null;linuxStatus=null;}});
        showSheet(dialog);refresh[0].run();
    }
    private boolean notificationsEnabled(){
        try{
            android.app.NotificationManager nm=getSystemService(android.app.NotificationManager.class);
            if(nm==null||!nm.areNotificationsEnabled())return false;
            android.app.NotificationChannel channel=nm.getNotificationChannel("accordcode-linux");
            return channel==null||channel.getImportance()!=android.app.NotificationManager.IMPORTANCE_NONE;
        }catch(RuntimeException|LinkageError ignored){return false;}
    }
    private boolean backgroundRestricted(){
        if(android.os.Build.VERSION.SDK_INT<28)return false;
        try{android.app.ActivityManager am=getSystemService(android.app.ActivityManager.class);
            return am!=null&&am.isBackgroundRestricted();}
        catch(RuntimeException|LinkageError ignored){return false;}
    }
    private void openAppSettings(){
        Intent intent=new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package",getPackageName(),null));
        try{startActivity(intent);}catch(RuntimeException ignored){
            Toast.makeText(this,"Open Android Settings, then Apps → AccordCode.",Toast.LENGTH_LONG).show();
        }
    }
    private boolean notificationPermissionGranted(){
        if(android.os.Build.VERSION.SDK_INT<33)return true;
        try{return checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)==PackageManager.PERMISSION_GRANTED;}
        catch(RuntimeException|LinkageError ignored){return false;}
    }
    private boolean shouldAskForNotifications(){
        return LinuxServicePolicy.askForNotifications(android.os.Build.VERSION.SDK_INT,notificationPermissionGranted(),prefs.getAll());
    }
    private void openNotificationSettings(){
        if(shouldAskForNotifications()){
            prefs.edit().putBoolean("linux_notification_prompted",true).apply();
            try{requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS},ENABLE_LINUX_NOTIFICATIONS);}
            catch(RuntimeException|LinkageError ignored){openAppSettings();}
        }else{
            Intent intent=new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_APP_PACKAGE,getPackageName());
            try{startActivity(intent);}catch(RuntimeException ignored){openAppSettings();}
        }
    }
    private boolean startAfterNotificationPrompt,startWhenResumed;
    private void startEmbedded(){
        if(shouldAskForNotifications()){
            new AlertDialog.Builder(this).setTitle("Linux in notifications")
                .setMessage("Show a persistent Linux status and Stop Linux button in the Android notification shade. Linux can still run and be stopped inside AccordCode if you decline.")
                .setNegativeButton("Continue without",(d,w)->{prefs.edit().putBoolean("linux_notification_prompted",true).apply();startEmbeddedService();})
                .setPositiveButton("Allow notifications",(d,w)->{
                    prefs.edit().putBoolean("linux_notification_prompted",true).apply();
                    startAfterNotificationPrompt=true;
                    try{requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS},ENABLE_LINUX_NOTIFICATIONS);}
                    catch(RuntimeException|LinkageError ignored){
                        startAfterNotificationPrompt=false;
                        Toast.makeText(this,"Android could not open notification permission. You can still stop Linux in AccordCode.",Toast.LENGTH_LONG).show();
                        startEmbeddedService();
                    }
                })
                .show();
            return;
        }
        startEmbeddedService();
    }
    @Override public void onRequestPermissionsResult(int code,String[] permissions,int[] grants){
        super.onRequestPermissionsResult(code,permissions,grants);
        if(code==PhoneChatVoice.REQUEST_MIC){if(grants.length==0||grants[0]!=PackageManager.PERMISSION_GRANTED)Toast.makeText(this,"Microphone permission denied.",Toast.LENGTH_SHORT).show();return;}
        if(code!=ENABLE_LINUX_NOTIFICATIONS)return;
        if(!notificationsEnabled())Toast.makeText(this,"Notifications disabled. Stop Linux inside AccordCode, or enable notifications in Android Settings.",Toast.LENGTH_LONG).show();
        if(startAfterNotificationPrompt){startAfterNotificationPrompt=false;startEmbeddedService();}
    }
    private void startEmbeddedService(){
        locationChecks.remove(EmbeddedLinux.LOCAL_ID);
        // A permission dialog may finish while the Activity is still paused on
        // some phones. Android 12+ refuses FGS startup from the background.
        if(isFinishing()||isDestroyed())return;
        if(LinuxServicePolicy.deferStart(screenForeground,isFinishing(),isDestroyed())){startWhenResumed=true;return;}
        startWhenResumed=false;
        try{startForegroundService(new Intent(this,LinuxService.class));}
        catch(RuntimeException|LinkageError failure){
            vm.foregroundStartRefused();
            if(linuxStatus!=null)linuxStatus.setText(vm.status);
        }
    }
    @Override protected void onNewIntent(Intent intent){
        super.onNewIntent(intent);setIntent(intent);openNotificationTarget(intent);
    }
    private void openNotificationTarget(Intent intent){
        if(intent==null||!LinuxService.OPEN_WORKSPACE.equals(intent.getAction()))return;
        intent.setAction(null);
        showLinuxHelp();
    }
    private boolean screenForeground;
    private static void screenWake(android.view.Window window,boolean keep){
        if(window==null)return;
        try{
            if(keep)window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        }catch(RuntimeException|LinkageError ignored){}
    }
    private final Runnable setupScreenPulse=new Runnable(){@Override public void run(){
        if(isFinishing()||isDestroyed())return;
        screenWake(getWindow(),vm!=null&&vm.setupActive()&&!phoneChatActive);
        ui.postDelayed(this,1000);
    }};
    @Override protected void onResume(){
        super.onResume();screenForeground=true;if(phoneChat!=null)phoneChat.foreground();ui.removeCallbacks(setupScreenPulse);ui.post(setupScreenPulse);
        if(startWhenResumed)ui.post(()->{if(startWhenResumed)startEmbeddedService();});
        else if(!autoStartConsidered)ui.post(()->{
            if(!screenForeground||isFinishing()||isDestroyed()||autoStartConsidered)return;
            autoStartConsidered=true;
            if(vm!=null&&vm.canAutoStart())try{
                startForegroundService(new Intent(this,LinuxService.class).setAction(LinuxService.AUTO_START));
            }catch(RuntimeException|LinkageError failure){vm.foregroundStartRefused();}
        });
    }
    @Override protected void onPause(){
        if(phoneChat!=null)phoneChat.pause();
        screenForeground=false;ui.removeCallbacks(setupScreenPulse);screenWake(getWindow(),false);
        if(linuxDialog!=null)screenWake(linuxDialog.getWindow(),false);
        super.onPause();
    }

    @Override public void onBackPressed() {
        if(settingsPage!=null){if(settingsBack!=null)settingsBack.run();return;}
        if(phoneChatActive&&phoneChat!=null&&phoneChat.back()){syncBack();return;}
        super.onBackPressed();
    }
    @Override protected void onDestroy() {
        activityDead=true;generation++;ui.removeCallbacksAndMessages(null);if(phoneChat!=null)phoneChat.close();clearSettingsPage(false);
        worker.shutdownNow();locationWorker.shutdownNow();harnessWorker.shutdown();updateWorker.shutdownNow();super.onDestroy();
    }
}
