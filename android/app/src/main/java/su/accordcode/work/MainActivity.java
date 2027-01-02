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
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.content.res.ColorStateList;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.text.InputType;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.webkit.*;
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
    private static final int PICK_FILE = 101, ENABLE_LINUX_NOTIFICATIONS = 103;
    private SharedPreferences prefs;
    private JSONArray entries = new JSONArray();
    private LinearLayout root;
    private TextView status;
    private WebView browser;
    private Endpoint browserEndpoint;
    private ValueCallback<Uri[]> pendingFile;
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final Handler ui = new Handler(Looper.getMainLooper());
    private AlertDialog linuxDialog;
    private TextView linuxStatus;
    private EmbeddedLinux vm;
    private final ExecutorService updateWorker = Executors.newSingleThreadExecutor();
    private boolean updateChecking, updateManualRequested;
    private Updates.Release availableUpdate;
    private volatile int generation = 0;
    private String browserWorkspaceId;
    private long workspaceBackEpoch;
    private boolean workspaceBackPending,workspaceBackDialog;
    private boolean busy = false;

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
        if(browser!=null && browserWorkspaceId!=null)out.putString("open_workspace_id",browserWorkspaceId);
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
            startupStage="workspace screen";
            showWorkspaces("");
            startupStage="notification target";
            try{
                Intent target=getIntent();
                if(target!=null && LinuxService.OPEN_WORKSPACE.equals(target.getAction()))openNotificationTarget(target);
                else if(sameUiState(state)){
                    String id=state.getString("open_workspace_id");
                    // Restore by local record ID only, never an address, token, or WebView history.
                    // A stopped guest must still be started explicitly by its owner.
                    if(id!=null && !id.isEmpty())for(int i=0;i<entries.length();i++){
                        JSONObject entry=entries.optJSONObject(i);
                        if(entry!=null && id.equals(entry.optString("id"))){
                            if(!EmbeddedLinux.LOCAL_ID.equals(id)||vm.ready&&!vm.stopping)openProject(entry);
                            else setStatus("Phone Linux is not running. Open Linux to reconnect.",MUTED);
                            break;
                        }
                    }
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
            boolean nested=settingsPage!=null||browser!=null;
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
    private final VoiceDictation voice = new VoiceDictation(this);
    private void destroyBrowser() {
        workspaceBackEpoch++;workspaceBackPending=false;workspaceBackDialog=false;
        voice.cancel(false);
        browserWorkspaceId=null;
        if (pendingFile != null) { pendingFile.onReceiveValue(null); pendingFile = null; }
        if (browser != null) {
            browser.stopLoading();
            browser.evaluateJavascript("try{sessionStorage.clear()}catch(e){}", null);
            browser.clearHistory();
            browser.clearCache(true);
            ViewGroup parent = (ViewGroup) browser.getParent();
            if (parent != null) parent.removeView(browser);
            browser.destroy();
            browser = null;
            browserEndpoint = null;
        }
        syncBack();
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
    private void showWorkspaces(String message) {
        generation++;busy=false;clearSettingsPage(false);refreshModelsPending=false;destroyBrowser();base();
        // Keep the add control visible while the list scrolls. A second navigation
        // destination never replaces the history or the current connection.
        LinearLayout bar=row();bar.setPadding(dp(12),0,dp(4),0);bar.setBackgroundColor(PANEL);
        ImageView icon=new ImageView(this);icon.setImageResource(R.drawable.ic_accord);
        bar.addView(icon,new LinearLayout.LayoutParams(dp(24),dp(24)));
        TextView name=strong("AccordCode",15,TEXT);name.setPadding(dp(8),0,0,0);bar.addView(name,grow());
        Button add=iconButton("+","Add workspace",v->showAddMenu());bar.addView(add,new LinearLayout.LayoutParams(dp(48),dp(48)));
        root.addView(bar,fill(48));rule(root);
        ScrollView scroll=new ScrollView(this);scroll.setVerticalScrollBarEnabled(false);
        LinearLayout body=column();body.setPadding(dp(12),dp(12),dp(12),dp(16));scroll.addView(body,fill(-2));adaptiveBody(scroll,body,896);
        body.addView(strong("Workspaces",22,TEXT));spacer(body,4);
        status=label(message,14,message.isEmpty()?MUTED:RED);status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setVisibility(message.isEmpty()?View.GONE:View.VISIBLE);body.addView(status,fill(-2));
        if(availableUpdate!=null){body.addView(button("Android update · "+availableUpdate.tag,false,v->showUpdateResult(availableUpdate)),fill(-2));spacer(body,6);}
        LinearLayout lanes=column();body.addView(lanes,fill(-2));
        LinearLayout recent=column(),connect=column();
        sectionLabel(connect,"Connect");LinearLayout devices=group(connect);
        compactEntry(devices,"▣","This phone",vm.ready?"Linux running":vm.installed()?"Linux installed":"Set up Debian",v->showLinuxHelp());
        seam(devices,42);compactEntry(devices,"⇄","Pair with PC or VPS","Use a remote workspace",v->addProject(null,true));
        sectionLabel(recent,"Recent");LinearLayout records=group(recent);int count=0;
        for(int i=0;i<entries.length();i++){JSONObject item=entries.optJSONObject(i);if(item==null)continue;if(count++>0)seam(records,42);addWorkspaceRow(records,item);}
        if(count==0){TextView empty=label("No workspaces connected yet.",14,MUTED);empty.setPadding(dp(12),dp(12),dp(12),dp(12));records.addView(empty);}
        LinearLayout first=count==0?connect:recent,second=count==0?recent:connect;
        lanes.addView(first,fill(-2));lanes.addView(second,fill(-2));
        lanes.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob)->{
            boolean wide=r-l>=dp(656);if((lanes.getOrientation()==LinearLayout.HORIZONTAL)==wide)return;
            lanes.setOrientation(wide?LinearLayout.HORIZONTAL:LinearLayout.VERTICAL);lanes.setBaselineAligned(false);
            first.setLayoutParams(wide?new LinearLayout.LayoutParams(0,-2,1):fill(-2));
            LinearLayout.LayoutParams tail=wide?new LinearLayout.LayoutParams(0,-2,1):fill(-2);tail.leftMargin=wide?dp(12):0;second.setLayoutParams(tail);
        });
        root.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
        LinearLayout nav=row();nav.setBackgroundColor(PANEL);nav.setPadding(dp(8),dp(2),dp(8),dp(2));rule(root);
        navItem(nav,"Workspaces",0,true,()->scroll.smoothScrollTo(0,0));
        navItem(nav,"Linux",1,false,this::showLinuxHelp);navItem(nav,"Settings",2,false,this::showAppMenu);
        root.addView(nav,fill(-2));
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
        card.setFocusable(true);card.setContentDescription("Open "+name);card.setOnClickListener(v->openProject(item));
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
            .setItems(new String[]{embedded?"Linux runtime":"Edit connection", "Forget workspace"}, (d, which) -> {
                if (which == 0) {
                    if(embedded)showLinuxHelp();
                    else addProject(item,ConnectionPolicy.paired(item.optString("origin"),item.optString("role")));
                }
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
    private void openProject(JSONObject item) {
        if (busy) return;
        if(EmbeddedLinux.LOCAL_ID.equals(item.optString("id"))){if(vm.stopping||!vm.ready){showLinuxHelp();return;}try{item.put("token",Vault.encrypt(EmbeddedLinux.LOCAL_ID,Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN),vm.token));}catch(Exception e){setStatus("Cannot access local keyring.",RED);return;}}
        busy = true; final int request = ++generation;
        setStatus("Opening " + item.optString("name", "workspace") + "…", MUTED);
        worker.execute(() -> {
            Endpoint endpoint;
            try { endpoint=Endpoint.parse(item.getString("origin")); }
            catch(Exception e) { runOnUiThread(()->{if(request==generation){busy=false;setStatus("Saved address is invalid.",RED);}});return; }
            try {
                if(!endpoint.local && "admin".equals(item.optString("role"))) throw new IOException("Remote administrator tokens are not accepted. Pair this device instead.");
                String token=Vault.decrypt(item.getString("id"),endpoint,item.getJSONObject("token"));
                ApiClient api=new ApiClient(endpoint);
                String version;
                for(int attempt=0;;attempt++){
                    if(request!=generation || Thread.currentThread().isInterrupted())return;
                    try{version=api.verifyServer().optString("version","unknown");break;}
                    catch(Exception failure){
                        long delay=ConnectionPolicy.probeRetryMillis(failure,attempt);
                        if(delay<0)throw failure;
                        Thread.sleep(delay);
                    }
                }
                final String engineVersion=version;
                JSONObject me=api.get("/devices/me",token);
                String state=me.optString("status"),role=me.optString("role");
                if (!state.equals("pending")&&!state.equals("approved")) throw new IOException("Device is not authorized.");
                if(!ConnectionPolicy.supportsRole(ConnectionPolicy.paired(endpoint.origin,item.optString("role")),endpoint,role))throw new IOException("Remote administrator tokens are not accepted. Pair this device instead.");
                String workspace="", sandbox="";
                if (role.equals("admin")&&state.equals("approved")) {
                    JSONObject workspaceInfo=api.get("/desktop/workspace",token);
                    workspace=workspaceInfo.optString("workspace","");sandbox=workspaceInfo.optString("sandbox","");
                }
                boolean firstConnection=false;
                if(EmbeddedLinux.LOCAL_ID.equals(item.optString("id"))&&endpoint.local&&role.equals("admin")&&state.equals("approved")){
                    JSONArray models=api.get("/models",token).optJSONArray("connections");
                    firstConnection=models!=null&&models.length()==0;
                }
                final boolean needsConnection=firstConnection;
                String actualWorkspace=workspace, actualSandbox=sandbox;
                runOnUiThread(()->{
                    if (request!=generation || isFinishing() || isDestroyed())return;
                    busy=false;
                    try { item.put("status",state).put("role",role).put("device_id",me.optString("device_id")); save(item); }catch(Exception ignored){}
                    if (state.equals("pending")) { showWorkspaces("");showPending(item); }
                    else {
                        showWork(item,endpoint,token,actualWorkspace,role,me.optBoolean("file_access"),actualSandbox,engineVersion);
                        if(needsConnection)showConnectionForm(item,endpoint,token);
                    }
                });
            } catch(Exception ex) {
                runOnUiThread(()->{if(request==generation&&!isFinishing()&&!isDestroyed()){busy=false;setStatus(explain(ex,endpoint),RED);}});
            }
        });
    }
    private LinearLayout settingsPage;
    private FrameLayout settingsOverlay;
    private Runnable settingsBack;
    private EditText settingsKey;
    private OpenRouterPolicy.ScreenAttempt settingsOAuth;
    private int settingsEpoch;
    private boolean settingsSecure;
    private boolean refreshModelsPending;
    private final ExecutorService connectionWorker=Executors.newSingleThreadExecutor();

    private boolean ownsLocalEngine(Endpoint endpoint,String token){
        return endpoint!=null&&ConnectionPolicy.LOCAL_ORIGIN.equals(endpoint.origin)&&vm!=null&&vm.ready&&!vm.stopping&&token!=null&&token.equals(vm.token);
    }
    private boolean canManageProviders(Endpoint endpoint,String token){return !activityDead&&ownsLocalEngine(endpoint,token);}
    private void clearSettingsPage(boolean refresh){
        settingsEpoch++;
        if(settingsOAuth!=null){settingsOAuth.abandoned();settingsOAuth=null;}
        if(harnessTerminal!=null){harnessTerminal.close();harnessTerminal=null;}
        if(settingsKey!=null){settingsKey.setText("");settingsKey=null;}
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
        if(refresh&&refreshModelsPending&&browser!=null){
            browser.evaluateJavascript("window.dispatchEvent(new Event('accordcode:connections-changed'))",null);
            refreshModelsPending=false;
        }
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
        sectionLabel(body,"Workspace");LinearLayout workspaceGroup=group(body);
        if(browser!=null&&endpoint!=null)settingsRow(workspaceGroup,"Workspace settings","Agent, permissions, MCP, marketplace",()->{
            clearSettingsPage(true);
            if(browser!=null)browser.evaluateJavascript("(function(){const b=document.getElementById('settings-open');if(b)b.click();})()",null);
        });
        boolean providers=canManageProviders(endpoint,token);
        boolean remote=endpoint!=null&&!endpoint.local;
        settingsRow(workspaceGroup,"Model connections",providers?"Manage API providers":remote?"Managed by PC / VPS":"Requires local Linux",()->{
            if(canManageProviders(endpoint,token))showProviderList(endpoint,token,"",false,()->showSettings(endpoint,token,details,refresh));
            else if(remote)Toast.makeText(this,"Edit providers on the server that owns this workspace.",Toast.LENGTH_LONG).show();
            else {clearSettingsPage(true);showLinuxHelp();}
        });
        if(!remote)settingsRow(workspaceGroup,"Harnesses",providers?"Codex · Claude Code · OpenCode":"Requires local Linux",()->{
            if(canManageProviders(endpoint,token))showHarnesses(endpoint,token,()->showSettings(endpoint,token,details,refresh));
            else {clearSettingsPage(true);showLinuxHelp();}
        });
        if(!details.isEmpty())settingsRow(workspaceGroup,"Workspace",details,()->{
            if(refresh!=null){clearSettingsPage(true);refresh.run();}
        });
        sectionLabel(body,"This phone");LinearLayout runtimeGroup=group(body);
        settingsRow(runtimeGroup,"Linux runtime",vm.ready?"Running":vm.installed()?"Installed":"Not installed",()->{clearSettingsPage(true);showLinuxHelp();});
        settingsRow(runtimeGroup,"Linux memory",memoryLabel(vm.memorySetting()),()->showMemorySettings(()->showSettings(endpoint,token,details,refresh)));
        if(!remote)settingsRow(runtimeGroup,"Tool access",vm.fullAccessSetting()?"Full · guest only":"Restricted",()->showToolAccessSettings(()->showSettings(endpoint,token,details,refresh)));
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
    private String providerError(Exception e){
        String msg=e.getMessage();
        if(msg!=null && msg.equals("Server returned HTTP 404."))return "This Linux engine does not support provider editing. Update AccordCode and restart Linux.";
        if(msg!=null && msg.equals("Server returned HTTP 400."))return "Linux rejected the fields. A changed provider origin requires a new API key.";
        if(msg!=null && msg.startsWith("Authorization rejected"))return "Linux authorization expired. Reopen the local workspace.";
        return "Could not reach or save to Linux. Check the runtime and try again.";
    }
    private void showProviderList(Endpoint endpoint,String token,String notice,boolean warning,Runnable back){
        if(!canManageProviders(endpoint,token)){clearSettingsPage(true);showLinuxHelp();return;}
        LinearLayout body=settingsScreen("Connections",back,false);int request=settingsEpoch;
        LinearLayout heading=row();heading.addView(label("Model providers",14,MUTED),grow());
        Button add=button("+ Add",true,v->showProviderEditor(endpoint,token,null,back));heading.addView(add,new LinearLayout.LayoutParams(dp(84),dp(48)));
        body.addView(heading);spacer(body,6);
        body.addView(button("Sign in with OpenRouter",false,v->showOpenRouterOAuth(endpoint,token,back)),fill(48));
        body.addView(button("Provider accounts (native clients)",false,v->showHarnesses(endpoint,token,()->showProviderList(endpoint,token,"",false,back))),fill(48));
        spacer(body,6);
        TextView info=label("",13,MUTED);info.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);body.addView(info,fill(-2));providerNotice(info,notice,warning);
        LinearLayout list=column();body.addView(list,fill(-2));
        list.addView(label("Loading…",13,MUTED));
        connectionWorker.execute(()->{
            JSONArray profiles=null;String failure="";
            try{
                if(!canManageProviders(endpoint,token))throw new IOException();
                profiles=new ApiClient(endpoint).get("/desktop/connections",token).getJSONArray("connections");
            }catch(Exception e){failure=providerError(e);}
            final JSONArray data=profiles;final String error=failure;
            runOnUiThread(()->{
                if(request!=settingsEpoch||isFinishing()||isDestroyed())return;
                list.removeAllViews();
                if(data==null){providerNotice(info,error,true);list.addView(button("Retry",false,v->showProviderList(endpoint,token,"",false,back)),fill(48));return;}
                if(data.length()==0){list.addView(label("No providers configured.",14,MUTED));spacer(list,8);return;}
                for(int i=0;i<data.length();i++){
                    JSONObject profile=data.optJSONObject(i);if(profile==null)continue;
                    String title=profile.optString("name","Connection");boolean active=profile.optBoolean("active");
                    String model=profile.optJSONArray("model_ids")!=null?profile.optJSONArray("model_ids").optString(0,"No model"):"No model";
                    String titleText=(active?"●  ":"")+title;
                    boolean editable=profile.optBoolean("editable",true)&&ProviderForm.protocolIndex(profile.optString("protocol"))>=0;
                    settingsRow(list,titleText,model+(active?"  ·  Active":"")+(editable?"":"  ·  Read-only"),()->{
                        if(editable)showProviderEditor(endpoint,token,profile,back);
                        else providerNotice(info,"This connection is managed by its native client.",true);
                    });
                }
            });
        });
    }
    private void showOpenRouterOAuth(Endpoint endpoint,String token,Runnable back){
        if(!canManageProviders(endpoint,token))return;
        Runnable list=()->showProviderList(endpoint,token,"",false,back);
        LinearLayout body=settingsScreen("OpenRouter",list,true);
        int request=settingsEpoch;
        body.addView(label("Your OpenRouter account and credits.",13,MUTED));
        EditText name=new EditText(this);name.setSingleLine(true);name.setText("OpenRouter");
        EditText models=new EditText(this);models.setSingleLine(true);models.setHint("provider/model");
        formField(body,"Connection name",name);formField(body,"Model IDs (comma separated)",models);
        TextView result=label("",13,MUTED);body.addView(result,fill(-2));
        Button begin=button("Continue",true,v->{});
        body.addView(begin,fill(48));
        begin.setOnClickListener(v->{
            String title=name.getText().toString().trim();
            JSONArray ids=new JSONArray();
            for(String part:models.getText().toString().split(",")){
                String id=part.trim();if(!id.isEmpty())ids.put(id);
            }
            if(title.isEmpty()||ids.length()==0||ids.length()>32){providerNotice(result,"Enter a name and 1–32 model IDs.",true);return;}
            begin.setEnabled(false);providerNotice(result,"Starting sign-in…",false);
            connectionWorker.execute(()->{
                JSONObject response=null;
                try{
                    if(canManageProviders(endpoint,token))
                        response=new ApiClient(endpoint).post("/desktop/oauth/openrouter/begin",token,new JSONObject().put("name",title).put("model_ids",ids));
                }catch(Exception ignored){}
                final JSONObject data=response;
                runOnUiThread(()->{
                    if(request!=settingsEpoch||activityDead||isDestroyed()){
                        if(data!=null)cancelOpenRouterOAuth(endpoint,token,data.optString("id"));return;
                    }
                    if(data==null||!OpenRouterPolicy.validId(data.optString("id"))||!validOpenRouterUrl(data.optString("url"))){
                        if(data!=null)cancelOpenRouterOAuth(endpoint,token,data.optString("id"));
                        begin.setEnabled(true);providerNotice(result,"Unable to start sign-in. Update the local engine and retry.",true);return;
                    }
                    showOpenRouterCode(endpoint,token,data.optString("id"),data.optString("url"),back);
                });
            });
        });
    }
    static boolean validOpenRouterUrl(String value){return OpenRouterPolicy.validUrl(value);}
    private void cancelOpenRouterOAuth(Endpoint endpoint,String token,String id){
        if(!OpenRouterPolicy.validId(id))return;
        Runnable cancel=()->{
            try{if(ownsLocalEngine(endpoint,token))new ApiClient(endpoint).post("/desktop/oauth/openrouter/cancel",token,new JSONObject().put("id",id));}
            catch(Exception ignored){}
        };
        try{connectionWorker.execute(cancel);}
        catch(java.util.concurrent.RejectedExecutionException destroyed){
            // Begin can complete while the Activity is being recreated. Cancel
            // this exact stale attempt even after its original executor closes.
            Thread cleanup=new Thread(cancel,"openrouter-cancel");cleanup.setDaemon(true);cleanup.start();
        }
    }
    private void showOpenRouterCode(Endpoint endpoint,String token,String id,String url,Runnable back){
        Runnable list=()->showProviderList(endpoint,token,"",false,back);
        Runnable cancel=list;
        LinearLayout body=settingsScreen("OpenRouter sign-in",cancel,true);
        OpenRouterPolicy.ScreenAttempt attempt=new OpenRouterPolicy.ScreenAttempt(()->cancelOpenRouterOAuth(endpoint,token,id));
        settingsOAuth=attempt;
        int request=settingsEpoch;
        body.addView(label("Authorize in your browser and enter the one-time code here.",14,MUTED));
        body.addView(button("Open OpenRouter",true,v->{
            if(!validOpenRouterUrl(url))return;
            try{startActivity(new Intent(Intent.ACTION_VIEW,Uri.parse(url)));}
            catch(Exception ignored){Toast.makeText(this,"No browser available",Toast.LENGTH_SHORT).show();}
        }),fill(48));
        EditText code=new EditText(this);code.setSingleLine(true);
        code.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        code.setSaveEnabled(false);code.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        code.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        code.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(4096)});
        settingsKey=code;
        formField(body,"Authorization code",code);
        TextView info=label("",13,MUTED);body.addView(info,fill(-2));
        Button finish=button("Connect",true,v->{});body.addView(finish,fill(48));
        Button abort=button("Cancel",false,v->cancel.run());body.addView(abort,fill(48));
        finish.setOnClickListener(v->{
            String value=code.getText().toString().trim();code.setText("");
            if(value.isEmpty()){providerNotice(info,"Enter the code from OpenRouter.",true);return;}
            attempt.submitted();finish.setEnabled(false);abort.setEnabled(false);code.setEnabled(false);
            settingsBack=()->Toast.makeText(this,"Finishing sign-in…",Toast.LENGTH_SHORT).show();
            providerNotice(info,"Connecting…",false);
            connectionWorker.execute(()->{
                boolean ok=false;
                try{if(canManageProviders(endpoint,token)){new ApiClient(endpoint).post("/desktop/oauth/openrouter/finish",token,new JSONObject().put("id",id).put("code",value));ok=true;}}
                catch(Exception ignored){}
                final boolean success=ok;
                if(!success)cancelOpenRouterOAuth(endpoint,token,id);
                runOnUiThread(()->{
                    if(request!=settingsEpoch||isDestroyed())return;
                    if(success){refreshModelsPending=true;showProviderList(endpoint,token,"OpenRouter connected.",false,back);}
                    else showProviderList(endpoint,token,"Sign-in failed or expired. Check your OpenRouter keys before repeating.",true,back);
                });
            });
        });
    }

    private void formField(LinearLayout body,String title,View field){
        TextView caption=label(title,12,MUTED);body.addView(caption);spacer(body,4);body.addView(field,fill(48));spacer(body,8);
    }
    private void chooseCatalog(java.util.List<String> ids,EditText destination){
        String previous=destination.getText().toString();
        java.util.LinkedHashSet<String> selected=new java.util.LinkedHashSet<>();
        if(!previous.trim().isEmpty())try{selected.addAll(java.util.Arrays.asList(ProviderForm.models(previous)));}catch(IllegalArgumentException ignored){}
        LinearLayout content=column();pad(content,12);EditText query=field("Search model IDs","",false);content.addView(query,fill(48));
        ListView list=new ListView(this);list.setChoiceMode(ListView.CHOICE_MODE_MULTIPLE);list.setDividerHeight(0);
        ArrayAdapter<String> rows=new ArrayAdapter<>(this,android.R.layout.simple_list_item_multiple_choice);
        list.setAdapter(rows);content.addView(list,new LinearLayout.LayoutParams(-1,0,1));
        TextView count=label("",13,MUTED);count.setPadding(0,dp(8),0,0);content.addView(count);
        Runnable update=()->{String filter=query.getText().toString().trim().toLowerCase(java.util.Locale.ROOT);
            rows.setNotifyOnChange(false);rows.clear();list.clearChoices();
            for(String id:ids)if(id.toLowerCase(java.util.Locale.ROOT).contains(filter))rows.add(id);
            rows.notifyDataSetChanged();for(int i=0;i<rows.getCount();i++)list.setItemChecked(i,selected.contains(rows.getItem(i)));
            count.setText(rows.getCount()+" shown · "+selected.size()+" selected");
        };
        query.addTextChangedListener(watch(update));list.setOnItemClickListener((parent,view,pos,id)->{
            String item=rows.getItem(pos);
            if(!selected.remove(item)){if(selected.size()>=32){list.setItemChecked(pos,false);Toast.makeText(this,"Choose up to 32 models.",Toast.LENGTH_SHORT).show();return;}selected.add(item);}
            count.setText(rows.getCount()+" shown · "+selected.size()+" selected");
        });update.run();
        AlertDialog picker=new AlertDialog.Builder(this).setTitle("Choose models").setView(content)
            .setNegativeButton("Cancel",null).setPositiveButton("Use selection",(d,w)->destination.setText(TextUtils.join(", ",selected))).create();
        if(picker.getWindow()!=null)picker.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        showSheet(picker);
        content.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob)->{
            int available=root.getHeight()-root.getPaddingTop()-root.getPaddingBottom();
            int want=Math.min(dp(280),Math.max(dp(48),available-dp(250)));
            if(list.getLayoutParams().height!=want)list.setLayoutParams(fillPx(want));
        });
        int initial=root.getHeight()-root.getPaddingTop()-root.getPaddingBottom();
        list.setLayoutParams(fillPx(Math.min(dp(280),Math.max(dp(48),initial-dp(250)))));
    }
    private LinearLayout.LayoutParams fillPx(int pixels){return new LinearLayout.LayoutParams(-1,pixels);}
    private static android.text.TextWatcher watch(Runnable action){return new android.text.TextWatcher(){
        public void beforeTextChanged(CharSequence value,int start,int count,int after){}
        public void onTextChanged(CharSequence value,int start,int before,int count){action.run();}
        public void afterTextChanged(android.text.Editable value){}
    };}
    private void showProviderEditor(Endpoint endpoint,String token,JSONObject profile,Runnable back){
        if(!canManageProviders(endpoint,token)){clearSettingsPage(true);showLinuxHelp();return;}
        boolean existing=profile!=null;
        Runnable listBack=()->showProviderList(endpoint,token,"",false,back);
        LinearLayout body=settingsScreen(existing?"Edit connection":"New connection",listBack,true);
        int request=settingsEpoch;
        EditText name=field("Provider name",existing?profile.optString("name"):"",false);
        EditText baseUrl=field("https://api.example.com/v1",existing?profile.optString("base_url"):"",false);
        baseUrl.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_URI);
        StringBuilder modelText=new StringBuilder();
        JSONArray savedModels=existing?profile.optJSONArray("model_ids"):null;
        if(savedModels!=null)for(int i=0;i<savedModels.length();i++){if(i>0)modelText.append(", ");modelText.append(savedModels.optString(i));}
        EditText models=field("Model ID",modelText.toString(),false);
        EditText key=field(existing?"Leave blank to keep saved key":"API key","",true);settingsKey=key;key.setSaveEnabled(false);
        Spinner protocol=new Spinner(this);protocol.setBackgroundColor(Color.TRANSPARENT);protocol.setPadding(dp(12),0,dp(8),0);
        ArrayAdapter<String> adapter=new ArrayAdapter<>(this,android.R.layout.simple_spinner_item,ProviderForm.LABELS);adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);protocol.setAdapter(adapter);
        int selected=existing?ProviderForm.protocolIndex(profile.optString("protocol")):0;
        protocol.setSelection(Math.max(0,selected));protocol.setContentDescription("Protocol");
        LinearLayout choice=row();choice.setBackground(shape(HIGH,8));choice.addView(protocol,new LinearLayout.LayoutParams(0,-1,1));
        TextView caret=label("▾",18,MUTED);caret.setGravity(Gravity.CENTER);caret.setContentDescription("Choose protocol");caret.setFocusable(true);choice.addView(caret,new LinearLayout.LayoutParams(dp(48),dp(48)));caret.setOnClickListener(v->protocol.performClick());
        if(!existing){
            TextView presetLabel=label("Provider preset",12,MUTED);body.addView(presetLabel);spacer(body,4);
            LinearLayout presets=row();Button deepseek=button("DeepSeek",false,v->{
                key.setText("");name.setText("DeepSeek");baseUrl.setText("https://api.deepseek.com");
                models.setText("");protocol.setSelection(0);
            });
            Button custom=button("Custom",false,v->{
                key.setText("");name.setText("");baseUrl.setText("");models.setText("");protocol.setSelection(0);
            });
            presets.addView(deepseek,new LinearLayout.LayoutParams(0,dp(48),1));presets.addView(new View(this),new LinearLayout.LayoutParams(dp(8),1));
            presets.addView(custom,new LinearLayout.LayoutParams(0,dp(48),1));body.addView(presets,fill(-2));spacer(body,14);
        }
        sectionLabel(body,"Provider");
        formField(body,"Name",name);formField(body,"API endpoint",baseUrl);formField(body,"Protocol",choice);formField(body,"API key",key);
        sectionLabel(body,"Models");
        Button discover=button("Load models",false,v->{});body.addView(discover,fill(-2));
        TextView selectedLabel=label("",13,TEXT);selectedLabel.setMaxLines(2);selectedLabel.setEllipsize(TextUtils.TruncateAt.END);
        selectedLabel.setPadding(dp(4),dp(6),dp(4),0);body.addView(selectedLabel,fill(-2));
        Button manual=button("Enter model IDs manually",false,v->{});manual.setBackground(buttonBg(Color.TRANSPARENT,8));manual.setTextColor(BLUE);body.addView(manual,fill(-2));
        LinearLayout manualFields=column();body.addView(manualFields,fill(-2));manualFields.setVisibility(View.GONE);
        formField(manualFields,"Model IDs · first is default",models);
        manual.setOnClickListener(v->{boolean open=manualFields.getVisibility()!=View.VISIBLE;manualFields.setVisibility(open?View.VISIBLE:View.GONE);manual.setText(open?"Hide manual entry":"Enter model IDs manually");if(open)models.requestFocus();});
        Runnable selectedChanged=()->{String value=models.getText().toString().trim();selectedLabel.setVisibility(value.isEmpty()?View.GONE:View.VISIBLE);selectedLabel.setText(value);};
        models.addTextChangedListener(watch(selectedChanged));selectedChanged.run();
        TextView hint=label(existing?"A different endpoint or protocol needs a new key.":"The API key is saved only in the Linux keyring.",12,MUTED);body.addView(hint);spacer(body,8);
        TextView outcome=label("",13,MUTED);outcome.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);body.addView(outcome,fill(-2));
        discover.setOnClickListener(v->{
            final JSONObject draft=new JSONObject();final String originalUrl=baseUrl.getText().toString(),originalKey=key.getText().toString();
            final int protocolIndex=protocol.getSelectedItemPosition();
            try{
                String address=ProviderForm.url(originalUrl),type=ProviderForm.PROTOCOLS[protocolIndex];
                String entered=ProviderForm.key(originalKey,existing && ProviderForm.sameEndpoint(address,type,profile.optString("base_url"),profile.optString("protocol")));
                draft.put("name",ProviderForm.title(name.getText().toString())).put("base_url",address).put("protocol",type);
                if(existing)draft.put("profile_id",profile.getString("id"));if(!entered.isEmpty())draft.put("api_key",entered);
            }catch(IllegalArgumentException invalid){providerNotice(outcome,invalid.getMessage(),true);return;}catch(Exception invalid){providerNotice(outcome,"Check the provider details.",true);return;}
            discover.setEnabled(false);providerNotice(outcome,"Loading model catalog…",false);
            connectionWorker.execute(()->{
                java.util.List<String> ids=new java.util.ArrayList<>();String failure="";
                try{
                    if(!canManageProviders(endpoint,token))throw new IOException();
                    JSONObject data=new ApiClient(endpoint).discover(token,draft);
                    if(!data.optBoolean("ok"))failure=ProviderForm.discoveryFailure(data.optString("code"));
                    else{JSONArray rows=data.getJSONArray("models");
                        for(int i=0;i<Math.min(1024,rows.length());i++){JSONObject item=rows.optJSONObject(i);if(item==null)continue;String id=item.optString("id","");
                            try{String[] checked=ProviderForm.models(id);if(checked.length==1 && checked[0].equals(id))ids.add(id);}catch(IllegalArgumentException ignored){}
                        }
                        if(ids.isEmpty())failure=ProviderForm.discoveryFailure("empty_catalog");
                    }
                }catch(Exception invalid){failure="Could not load models. Check Linux and your provider, or enter an ID manually.";}
                final String message=failure;
                runOnUiThread(()->{
                    if(request!=settingsEpoch||isDestroyed()||!canManageProviders(endpoint,token))return;
                    discover.setEnabled(true);
                    if(!originalUrl.contentEquals(baseUrl.getText())||!originalKey.contentEquals(key.getText())||protocolIndex!=protocol.getSelectedItemPosition()){
                        providerNotice(outcome,"Provider details changed. Reload the model list.",true);return;}
                    providerNotice(outcome,message,!message.isEmpty());if(message.isEmpty())chooseCatalog(ids,models);
                });
            });
        });
        LinearLayout footer=row();footer.setPadding(dp(12),dp(6),dp(12),dp(8));footer.setBackgroundColor(PANEL);
        Button cancel=button("Cancel",false,v->listBack.run());Button saveButton=button("Save & verify",true,v->{});
        footer.addView(cancel,new LinearLayout.LayoutParams(0,dp(48),1));View gap=new View(this);footer.addView(gap,new LinearLayout.LayoutParams(dp(8),1));
        footer.addView(saveButton,new LinearLayout.LayoutParams(0,dp(48),2));rule(settingsPage);settingsPage.addView(footer,fill(-2));
        Button activate=button("Use saved connection",false,v->{});
        Button verify=button("Verify saved connection",false,v->{});
        if(existing){
            spacer(body,12);body.addView(verify,fill(48));
            if(!profile.optBoolean("active")){spacer(body,8);body.addView(activate,fill(48));}
        }
        verify.setOnClickListener(v->{
            verify.setEnabled(false);activate.setEnabled(false);saveButton.setEnabled(false);providerNotice(outcome,"Checking saved provider…",false);
            connectionWorker.execute(()->{
                String message;boolean ok=false;
                try{
                    if(!canManageProviders(endpoint,token))throw new IOException();
                    JSONObject check=new ApiClient(endpoint).post(ProviderForm.route(profile.getString("id"))+"/test",token,new JSONObject());
                    ok=check.optBoolean("ok");message=ProviderForm.verification(check.optString("code"));
                }catch(Exception ignored){message="Saved connection could not be verified. Check Linux and try again.";}
                final String result=message;final boolean passed=ok;
                runOnUiThread(()->{if(request!=settingsEpoch||isDestroyed())return;verify.setEnabled(true);activate.setEnabled(true);saveButton.setEnabled(true);providerNotice(outcome,result,!passed);});
            });
        });
        activate.setOnClickListener(v->{
            activate.setEnabled(false);verify.setEnabled(false);saveButton.setEnabled(false);providerNotice(outcome,"Activating…",false);
            connectionWorker.execute(()->{
                boolean ok=false;String error="";
                try{if(!canManageProviders(endpoint,token))throw new IOException();new ApiClient(endpoint).post(ProviderForm.route(profile.getString("id"))+"/activate",token,new JSONObject());ok=true;}catch(Exception e){error=providerError(e);}
                final boolean result=ok;final String failure=error;
                runOnUiThread(()->{if(request!=settingsEpoch||isDestroyed())return;activate.setEnabled(true);verify.setEnabled(true);saveButton.setEnabled(true);if(result){refreshModelsPending=true;showProviderList(endpoint,token,"Connection is active.",false,back);}else providerNotice(outcome,failure,true);});
            });
        });
        saveButton.setOnClickListener(v->{
            final JSONObject payload=new JSONObject();
            try{
                payload.put("name",ProviderForm.title(name.getText().toString())).put("base_url",ProviderForm.url(baseUrl.getText().toString()))
                    .put("protocol",ProviderForm.PROTOCOLS[protocol.getSelectedItemPosition()]);
                JSONArray ids=new JSONArray();for(String id:ProviderForm.models(models.getText().toString()))ids.put(id);payload.put("model_ids",ids);
                String inputKey=ProviderForm.key(key.getText().toString(),existing && ProviderForm.sameEndpoint(payload.getString("base_url"),payload.getString("protocol"),profile.optString("base_url"),profile.optString("protocol")));
                if(!inputKey.isEmpty())payload.put("api_key",inputKey);
            }catch(IllegalArgumentException e){providerNotice(outcome,e.getMessage(),true);return;}catch(Exception e){providerNotice(outcome,"Invalid fields.",true);return;}
            saveButton.setEnabled(false);cancel.setEnabled(false);activate.setEnabled(false);verify.setEnabled(false);settingsBack=()->{};
            name.setEnabled(false);baseUrl.setEnabled(false);models.setEnabled(false);key.setEnabled(false);protocol.setEnabled(false);
            providerNotice(outcome,"Saving in Linux…",false);
            connectionWorker.execute(()->{
                boolean saved=false,verified=false;String message="";
                try{
                    if(!canManageProviders(endpoint,token))throw new IOException();
                    ApiClient api=new ApiClient(endpoint);
                    JSONObject response=existing?api.put(ProviderForm.route(profile.getString("id")),token,payload):api.post("/desktop/connections",token,payload);
                    payload.remove("api_key");
                    String id=response.getString("id");saved=true;
                    JSONObject check=api.post(ProviderForm.route(id)+"/test",token,new JSONObject());
                    verified=check.optBoolean("ok");message=ProviderForm.verification(check.optString("code"));
                }catch(Exception e){message=saved?"Saved. Endpoint verification unavailable.":"Not saved. "+providerError(e);}
                finally{payload.remove("api_key");}
                final boolean didSave=saved,passed=verified;final String detail=message;
                runOnUiThread(()->{
                    if(request!=settingsEpoch||isFinishing()||isDestroyed())return;
                    settingsBack=listBack;key.setText("");cancel.setEnabled(true);
                    if(didSave){refreshModelsPending=true;showProviderList(endpoint,token,detail,!passed,back);}
                    else{name.setEnabled(true);baseUrl.setEnabled(true);models.setEnabled(true);key.setEnabled(true);protocol.setEnabled(true);saveButton.setEnabled(true);activate.setEnabled(true);verify.setEnabled(true);providerNotice(outcome,detail,true);}
                });
            });
        });
    }
    private void showConnectionForm(JSONObject item,Endpoint endpoint,String token){
        if(!canManageProviders(endpoint,token))return;
        showProviderList(endpoint,token,"",false,()->clearSettingsPage(true));
    }

    private final ExecutorService harnessWorker=Executors.newSingleThreadExecutor();
    private HarnessTerminal harnessTerminal;
    private void showHarnesses(Endpoint endpoint,String token,Runnable back){
        if(!canManageProviders(endpoint,token)){clearSettingsPage(true);showLinuxHelp();return;}
        LinearLayout body=settingsScreen("Harnesses",back,false);int request=settingsEpoch;
        body.addView(label("Optional native clients inside your private Linux workspace.",13,MUTED));spacer(body,8);
        TextView info=label("Loading…",13,MUTED);info.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);body.addView(info);
        LinearLayout list=column();body.addView(list,fill(-2));
        harnessWorker.execute(()->{
            JSONArray profiles=null;String error="";
            try{
                if(!canManageProviders(endpoint,token))throw new IOException();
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
                    if(!canManageProviders(endpoint,token))throw new IOException();
                    state=new HarnessApi(endpoint,token).observe(client);
                }catch(Exception ignored){state=null;}
                final String observed=state;
                runOnUiThread(()->{
                    if(request!=settingsEpoch||isDestroyed()||!canManageProviders(endpoint,token))return;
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
                            if(request!=settingsEpoch||!canManageProviders(endpoint,token))return;
                            review.setEnabled(false);
                            harnessWorker.execute(()->{
                                boolean ok=canManageProviders(endpoint,token)&&vm.harnessJobs.acknowledge(token,entry,observed);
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
        if(request!=settingsEpoch||activityDead||isFinishing()||isDestroyed()||!canManageProviders(endpoint,token))return;
        setHarnessEnabled(card,false);progress.setVisibility(View.VISIBLE);progress.setTextColor(MUTED);progress.setText("Starting…");
        harnessWorker.execute(()->{
            vm.harnessJobs.submit(token,client,action,()->canManageProviders(endpoint,token),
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
                boolean cancelled=false;try{if(canManageProviders(endpoint,token)){new HarnessApi(endpoint,token).cancelJob(id);cancelled=true;}}catch(Exception ignored){}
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
            try{if(canManageProviders(endpoint,token))result=new HarnessApi(endpoint,token).job(id);}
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
                    if(!canManageProviders(endpoint,token)){providerNotice(progress,"Linux disconnected. Reopen Harnesses after reconnecting.",true);return;}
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
                        boolean cleared=canManageProviders(endpoint,token)&&vm.harnessJobs.terminal(token,client,id,false);
                        runOnUiThread(()->{
                            if(request!=settingsEpoch||isDestroyed()||!canManageProviders(endpoint,token))return;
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
        if(!canManageProviders(endpoint,token)){clearSettingsPage(true);showLinuxHelp();return;}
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

    private void showWork(JSONObject item, Endpoint endpoint, String token, String path, String role, boolean files, String sandbox, String engineVersion) {
        clearSettingsPage(false);refreshModelsPending=false;destroyBrowser(); base();
        LinearLayout workBar=row(); workBar.setBackgroundColor(PANEL);workBar.setPadding(dp(4),0,dp(4),0);
        Button back=iconButton("‹","Workspaces",v->requestWorkspaceBack(false));
        workBar.addView(back,new LinearLayout.LayoutParams(dp(48),dp(48)));
        LinearLayout title=column(); title.setPadding(dp(10),0,dp(4),0);
        TextView name=strong(item.optString("name"),15,TEXT);name.setMaxLines(1);name.setEllipsize(TextUtils.TruncateAt.END);title.addView(name);
        String permissions=sandbox.equals("read-only")?"Read-only":role.equals("admin")?"Admin":files?"Confirm edits":"Read-only";
        TextView metadata=label((ConnectionPolicy.paired(endpoint.origin,role)?"Remote Linux":"Phone Linux")+"  ·  "+permissions,11,GREEN);
        metadata.setMaxLines(1);metadata.setEllipsize(TextUtils.TruncateAt.END);title.addView(metadata);workBar.addView(title,grow());
        Button more=iconButton("⚙","Settings",v->showSettings(endpoint,token,"Engine "+engineVersion+" · "+permissions,()->{
            showWorkspaces("");openProject(item);
        }));
        workBar.addView(more,new LinearLayout.LayoutParams(dp(48),dp(48)));
        root.addView(workBar,fill(48));

        browserWorkspaceId=item.optString("id");
        browserEndpoint = endpoint;
        WebView web = new WebView(this);
        browser = web; web.setBackgroundColor(BG);syncBack();
        WebView.setWebContentsDebuggingEnabled(false);
        WebSettings settings=web.getSettings();
        settings.setJavaScriptEnabled(true); settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        // Content URIs are only available via the explicit document picker below; no storage permission.
        settings.setAllowContentAccess(true);
        settings.setAllowFileAccessFromFileURLs(false);settings.setAllowUniversalAccessFromFileURLs(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setJavaScriptCanOpenWindowsAutomatically(false);settings.setSupportMultipleWindows(false);
        settings.setGeolocationEnabled(false);settings.setMediaPlaybackRequiresUserGesture(true);
        settings.setCacheMode(WebSettings.LOAD_NO_CACHE); settings.setSafeBrowsingEnabled(true);
        CookieManager.getInstance().setAcceptCookie(false);
        CookieManager.getInstance().setAcceptThirdPartyCookies(web,false);
        web.setWebViewClient(new WebViewClient(){
            @Override public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest req) {
                String target=req.getUrl().toString();
                if(endpoint.contains(target)) return false;
                if(req.isForMainFrame()&&req.hasGesture()&&browser==v&&v.getUrl()!=null&&endpoint.contains(v.getUrl())){
                    if(ConnectionPolicy.LOCAL_ORIGIN.equals(endpoint.origin) && screenForeground &&
                            ("accordcode://voice/start".equals(target) || "accordcode://voice/stop".equals(target) ||
                             "accordcode://voice/cancel".equals(target))) {
                        if("accordcode://voice/start".equals(target))voice.start(v);
                        else if("accordcode://voice/stop".equals(target))voice.stop(v);
                        else voice.cancel(true);
                    } else if("accordcode://connections".equals(target)&&role.equals("admin")&&canManageProviders(endpoint,token))
                        showProviderList(endpoint,token,"",false,()->clearSettingsPage(true));
                    else if("accordcode://linux".equals(target))showLinuxHelp();
                    else if("accordcode://workspaces".equals(target))requestWorkspaceBack(false);
                    else if("accordcode://settings".equals(target))
                        showSettings(endpoint,token,"Engine "+engineVersion+" · "+permissions,()->{showWorkspaces("");openProject(item);});
                }
                return true;
            }
            @Override public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest req) {
                if(endpoint.contains(req.getUrl().toString())) return null;
                return new WebResourceResponse("text/plain","UTF-8",403,"Blocked origin",java.util.Collections.emptyMap(),new ByteArrayInputStream(new byte[0]));
            }
            @Override public void onPageStarted(WebView v,String url,android.graphics.Bitmap icon) {
                if(browser==v)voice.cancel(false);
            }
            @Override public void onPageFinished(WebView v,String url) {
                if(endpoint.contains(url)&&browser==v) {
                    // Exact packaged mobile stylesheet, scoped to Android so desktop is unaffected.
                    String voiceMarker = "window.__accordcodeNativeVoice="+
                            (ConnectionPolicy.LOCAL_ORIGIN.equals(endpoint.origin)?"true":"false")+
                            ";window.dispatchEvent(new CustomEvent('accordcode:voice',{detail:{state:'idle'}}));";
                    v.evaluateJavascript(voiceMarker,null);
                    String providerClass=role.equals("admin")&&canManageProviders(endpoint,token)?"document.body.classList.add('android-native');":"";
                    v.evaluateJavascript("(function(){document.documentElement.classList.add('android-app');document.body.classList.add('android-app');document.documentElement.dataset.androidTheme='"+(lightTheme?"light":"dark")+"';"+providerClass+
                        "if(!document.getElementById('accord-android-style')){const s=document.createElement('style');s.id='accord-android-style';s.textContent="+JSONObject.quote(mobileStyle+"\n:root.android-app[data-android-theme]{--accent:"+colorCss(BLUE)+";--mode:"+colorCss(BLUE)+";}")+";document.head.append(s);}"+
                        "return ("+(mobileWorkspaceScript.isEmpty()?"false":mobileWorkspaceScript)+");})()",result->{
                        // Older connected engines or any injection failure keep the native header.
                        if(browser==v)workBar.setVisibility("true".equals(result)?View.GONE:View.VISIBLE);
                    });
                }
            }
            @Override public boolean onRenderProcessGone(WebView v, RenderProcessGoneDetail detail) {
                // Renderer is already dead. Never send JS or callbacks to it; clear only this view.
                boolean wasCurrent = browser == v;
                if (wasCurrent) {
                    workspaceBackEpoch++;workspaceBackPending=false;workspaceBackDialog=false;
                    voice.cancel(false);
                    pendingFile = null;
                    browser = null;
                    browserEndpoint = null;
                }
                if (v.getParent() instanceof ViewGroup) ((ViewGroup) v.getParent()).removeView(v);
                v.destroy();
                if (wasCurrent && !isFinishing() && !isDestroyed()) {
                    showWorkspaces("WebView renderer stopped. Reopen the workspace to reconnect.");
                }
                return true;
            }
            @Override public void onReceivedError(WebView v,WebResourceRequest request,WebResourceError error) {
                if (request.isForMainFrame() && browser==v) showWorkspaces("Engine disconnected. Reopen the workspace after restarting or reconnecting Linux.");
            }
            @Override public void onReceivedSslError(WebView v,SslErrorHandler handler,android.net.http.SslError error) { handler.cancel(); }
        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override public void onPermissionRequest(PermissionRequest req) { req.deny(); }
            @Override public void onGeolocationPermissionsShowPrompt(String origin,GeolocationPermissions.Callback cb){cb.invoke(origin,false,false);}
            @Override public boolean onShowFileChooser(WebView v, ValueCallback<Uri[]> cb,FileChooserParams params) {
                if(v!=browser||browserEndpoint==null){cb.onReceiveValue(null);return true;}
                if(pendingFile!=null)pendingFile.onReceiveValue(null);
                pendingFile=cb;
                Intent choose=new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                try { startActivityForResult(choose,PICK_FILE); }
                catch(ActivityNotFoundException e){pendingFile.onReceiveValue(null);pendingFile=null;}
                return true;
            }
        });
        root.addView(web,new LinearLayout.LayoutParams(-1,0,1));
        WebStorage.getInstance().deleteAllData();
        web.loadUrl(endpoint.bootstrap(token,path));
    }

    @Override protected void onActivityResult(int code,int result,Intent data) {
        super.onActivityResult(code,result,data);
        if(code!=PICK_FILE||pendingFile==null)return;
        ValueCallback<Uri[]> cb=pendingFile;pendingFile=null;
        Uri uri=result==RESULT_OK&&data!=null?data.getData():null;
        if(uri==null||!"content".equals(uri.getScheme())){cb.onReceiveValue(null);return;}
        long size=-1;
        try(Cursor c=getContentResolver().query(uri,new String[]{OpenableColumns.SIZE},null,null,null)){
            if(c!=null&&c.moveToFirst()&&!c.isNull(0))size=c.getLong(0);
        }catch(Exception ignored){}
        if(size<0||size>32768){
            Toast.makeText(this,"Select a text document with a known size of at most 32 KiB.",Toast.LENGTH_LONG).show();cb.onReceiveValue(null);return;
        }
        cb.onReceiveValue(new Uri[]{uri});
    }

    private String appVersion(){
        try{return getPackageManager().getPackageInfo(getPackageName(),0).versionName;}
        catch(Exception ignored){return "unknown";}
    }
    private void showAppMenu(){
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
                }else if(verified&&availableUpdate!=null&&browser==null&&!busy)setStatus("Android update available: "+availableUpdate.tag+". Open settings to review.",BLUE);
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
        linuxStatus=label(vm.available()?vm.status:"Linux unavailable on this device.",14,vm.available()?TEXT:RED);
        linuxStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);runtimeCard.addView(linuxStatus);
        if(!vm.installed()&&vm.available()){spacer(runtimeCard,8);runtimeCard.addView(label(vm.installSummary(),12,MUTED));}
        box.addView(runtimeCard);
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
        linuxDialog=dialog;final boolean[] autoOpen={false};
        repair.setOnClickListener(v->new AlertDialog.Builder(this).setTitle("Repair Linux bootstrap?")
            .setMessage("Repair startup files. Projects, disk and keyring stay intact.")
            .setNegativeButton("Cancel",null).setPositiveButton("Repair & start",(d,w)->{if(vm.requestRepair()){autoOpen[0]=true;startEmbedded();}}).show());
        primary.setOnClickListener(v->{
            if(vm.ready){connectEmbedded(dialog);return;}
            if(vm.busy){new Thread(()->vm.stop()).start();return;}
            if(!vm.available())return;
            if(vm.installed()){autoOpen[0]=true;startEmbedded();return;}
            new AlertDialog.Builder(this).setTitle("Install Linux?")
                .setMessage(vm.installSummary())
                .setNegativeButton("Cancel",null).setPositiveButton("Install",(d,w)->{autoOpen[0]=true;startEmbedded();}).show();
        });
        final Runnable[] refresh={null};
        refresh[0]=()->{
            if(!dialog.isShowing()||isFinishing()||isDestroyed())return;
            linuxStatus.setText(vm.available()?vm.status:"Linux unavailable on this device.");
            progress.setVisibility((vm.busy||vm.stopping)?View.VISIBLE:View.GONE);progress.setIndeterminate(vm.percent<0);if(vm.percent>=0)progress.setProgress(vm.percent);
            primary.setEnabled(vm.available()&&!vm.stopping);primary.setText(vm.stopping?"Stopping…":vm.ready?"Open workspace":vm.busy?"Cancel / stop":vm.installed()?"Start Linux":"Install Linux");
            stop.setVisibility(vm.ready?View.VISIBLE:View.GONE);stop.setEnabled(!vm.stopping);
            repair.setVisibility(vm.canRepair()?View.VISIBLE:View.GONE);
            diagnostics.setVisibility(vm.hasBootDiagnostics()?View.VISIBLE:View.GONE);disclose.setVisibility(vm.canRepair()||vm.hasBootDiagnostics()?View.VISIBLE:View.GONE);
            screenWake(dialog.getWindow(),screenForeground&&vm.setupActive());
            notificationSettings.setVisibility(notificationsEnabled()?View.GONE:View.VISIBLE);
            boolean restricted=backgroundRestricted();
            backgroundHint.setVisibility(restricted?View.VISIBLE:View.GONE);powerSettings.setVisibility(restricted?View.VISIBLE:View.GONE);
            if(vm.ready&&!vm.stopping&&autoOpen[0]){connectEmbedded(dialog);return;}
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
        if(code==VoiceDictation.REQUEST_MIC){
            if(browser!=null && grants.length>0 && grants[0]!=PackageManager.PERMISSION_GRANTED)
                VoiceDictation.send(browser,"error","message","Microphone permission denied.");
            return;
        }
        if(code!=ENABLE_LINUX_NOTIFICATIONS)return;
        if(!notificationsEnabled())Toast.makeText(this,"Notifications disabled. Stop Linux inside AccordCode, or enable notifications in Android Settings.",Toast.LENGTH_LONG).show();
        if(startAfterNotificationPrompt){startAfterNotificationPrompt=false;startEmbeddedService();}
    }
    private void startEmbeddedService(){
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
        if(vm.ready&&!vm.stopping){connectEmbedded(linuxDialog);return;}
        if(vm.busy||vm.stopping)showLinuxHelp();
    }
    private void connectEmbedded(AlertDialog dialog){
        try{
            String token=vm.token;
            if(vm.stopping||!vm.ready||token==null)return;
            Endpoint endpoint=Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN);
            JSONObject saved=new JSONObject().put("id",EmbeddedLinux.LOCAL_ID).put("name","Phone Linux").put("origin",endpoint.origin)
                .put("role","admin").put("status","approved").put("token",Vault.encrypt(EmbeddedLinux.LOCAL_ID,endpoint,token));
            if(!save(saved))throw new IOException("Cannot save workspace.");
            if(dialog!=null)dialog.dismiss();showWorkspaces("");openProject(saved);
        }catch(Exception e){if(linuxStatus!=null){linuxStatus.setTextColor(RED);linuxStatus.setText("Could not open local workspace. Retry.");}}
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
        screenWake(getWindow(),vm!=null&&vm.setupActive());
        ui.postDelayed(this,1000);
    }};
    @Override protected void onResume(){
        super.onResume();screenForeground=true;ui.removeCallbacks(setupScreenPulse);ui.post(setupScreenPulse);
        if(startWhenResumed)ui.post(()->{if(startWhenResumed)startEmbeddedService();});
    }
    @Override protected void onPause(){
        voice.cancel(true);
        screenForeground=false;ui.removeCallbacks(setupScreenPulse);screenWake(getWindow(),false);
        if(linuxDialog!=null)screenWake(linuxDialog.getWindow(),false);
        super.onPause();
    }

    // Never synthesize Escape: in the shared chat that can stop a running tool.
    // The bridge returns only a UI state, not the contents of the user's draft.
    private void requestWorkspaceBack(boolean dismissTransient) {
        final WebView target=browser;
        if(target==null||workspaceBackPending||workspaceBackDialog||isFinishing()||isDestroyed())return;
        workspaceBackPending=true;final long epoch=++workspaceBackEpoch;
        ui.postDelayed(()->{
            if(epoch!=workspaceBackEpoch||browser!=target||!workspaceBackPending)return;
            workspaceBackPending=false;workspaceBackEpoch++;
            Toast.makeText(this,"Workspace is not responding. Try Back again.",Toast.LENGTH_SHORT).show();
        },1800);
        try{
            target.evaluateJavascript("(function(){return typeof window.__accordAndroidBack==='function'?window.__accordAndroidBack("+dismissTransient+"):'unknown';})()",result->{
                if(epoch!=workspaceBackEpoch||browser!=target||isFinishing()||isDestroyed())return;
                workspaceBackPending=false;
                if(settingsPage!=null||"\"handled\"".equals(result))return;
                if("\"leave\"".equals(result)){showWorkspaces("");return;}
                // Old or incompatible pages might still have an unsent draft.
                workspaceBackDialog=true;
                final AlertDialog confirm=new AlertDialog.Builder(this)
                    .setTitle("Leave workspace?")
                    .setMessage("\"draft\"".equals(result)?"Unsent drafts in this workspace will be discarded. Submitted tasks remain saved.":"Unsent text may be discarded. Submitted tasks remain saved.")
                    .setNegativeButton("Stay",null)
                    .setPositiveButton("Leave",(d,w)->{if(browser==target&&settingsPage==null)showWorkspaces("");}).create();
                confirm.setOnDismissListener(d->workspaceBackDialog=false);
                confirm.show();
            });
        }catch(RuntimeException failure){
            workspaceBackPending=false;workspaceBackEpoch++;
            Toast.makeText(this,"Workspace is not responding. Try Back again.",Toast.LENGTH_SHORT).show();
        }
    }
    @Override public void onBackPressed() {
        if(settingsPage!=null){if(settingsBack!=null)settingsBack.run();return;}
        if(browser!=null)requestWorkspaceBack(true);else super.onBackPressed();
    }
    @Override protected void onDestroy() {
        activityDead=true;generation++;ui.removeCallbacksAndMessages(null);clearSettingsPage(false);destroyBrowser();
        worker.shutdownNow();connectionWorker.shutdown();harnessWorker.shutdown();updateWorker.shutdownNow();super.onDestroy();
    }
}
