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
    private int BG=0xff14171d,PANEL=0xff1c2028,HIGH=0xff2b303b;
    private int TEXT=0xffe2e5ef,MUTED=0xffc2c6d1,BLUE=0xffaec6ff,ON_BLUE=0xff0b2e68;
    private int GREEN=0xffa8d5b4,RED=0xffffb4ab,DIVIDER=0xff454955,SECONDARY=0xff38465f;
    private boolean lightTheme;
    private String mobileStyle="";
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
    private int generation = 0;
    private boolean busy = false;

    private boolean compatibilityUi;
    private static final String UI_STATE_VERSION="accordcode_ui_state_version";
    private static final int CURRENT_UI_STATE=10010;
    private String startupStage="theme";
    private boolean sameUiState(Bundle state){
        try{return state!=null&&state.getInt(UI_STATE_VERSION,-1)==CURRENT_UI_STATE;}
        catch(RuntimeException|LinkageError invalid){startupWarning("old UI state",invalid);return false;}
    }
    @Override protected void onSaveInstanceState(Bundle out){super.onSaveInstanceState(out);out.putInt(UI_STATE_VERSION,CURRENT_UI_STATE);}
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
            if(lightTheme){setTheme(compatibilityUi?android.R.style.Theme_Material_Light_NoActionBar:R.style.AccordLightTheme);BG=0xfff9f9ff;PANEL=0xffeceef6;HIGH=0xffe0e4ef;TEXT=0xff191b25;MUTED=0xff444754;BLUE=0xff3c5dad;ON_BLUE=0xffffffff;GREEN=0xff226a43;RED=0xffba1a1a;DIVIDER=0xffc4c6d0;SECONDARY=0xffdce5ff;}
            else if(compatibilityUi)setTheme(android.R.style.Theme_Material_NoActionBar);
        } catch(RuntimeException|LinkageError failure) {
            startupWarning("theme",failure);compatibilityUi=true;
            try{setTheme(android.R.style.Theme_Material_NoActionBar);}catch(RuntimeException ignored){}
        }
        // Only transient view state is versioned; durable workspace preferences and VM data are untouched.
        super.onCreate(sameUiState(state)?state:null);
        try {
            startupStage="assets";
            try(java.io.InputStream in=getAssets().open("mobile-material.css")){
                java.io.ByteArrayOutputStream bytes=new java.io.ByteArrayOutputStream();byte[] buffer=new byte[4096];for(int n;(n=in.read(buffer))!=-1;)bytes.write(buffer,0,n);
                mobileStyle=bytes.toString("UTF-8");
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
            try{openNotificationTarget(getIntent());}catch(RuntimeException failure){startupWarning(startupStage,failure);}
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
        final String diagnostic=startupDiagnostic(stage,failure);startupWarning(stage,failure);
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
    private void applySystemBars(){
        // These cosmetic calls are not part of startup correctness. Some Android OEM
        // windows do not have an InsetsController until attached; use the stable
        // legacy decor flags instead of accessing a not-yet-attached controller.
        try{
            android.view.Window window=getWindow();if(window==null)return;
            window.setStatusBarColor(BG);window.setNavigationBarColor(BG);
            View decor=window.getDecorView();if(decor==null)return;
            int flags=View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR|View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            int existing=decor.getSystemUiVisibility();decor.setSystemUiVisibility(lightTheme?existing|flags:existing&~flags);
        }catch(RuntimeException|LinkageError failure){startupWarning("system bars",failure);}
    }
    @Override public void onWindowFocusChanged(boolean focused){super.onWindowFocusChanged(focused);if(focused&&root!=null)applySystemBars();}

    private int dp(float n) { return (int) (getResources().getDisplayMetrics().density * n + .5f); }
    private LinearLayout column() { LinearLayout l = new LinearLayout(this); l.setOrientation(LinearLayout.VERTICAL); return l; }
    private LinearLayout row() { LinearLayout l = new LinearLayout(this); l.setGravity(Gravity.CENTER_VERTICAL); return l; }
    private LinearLayout.LayoutParams fill(int height) { return new LinearLayout.LayoutParams(-1, height < 0 ? height : dp(height)); }
    private LinearLayout.LayoutParams grow() { return new LinearLayout.LayoutParams(0, -2, 1); }
    private TextView label(String text, float sp, int color) {
        TextView t = new TextView(this);
        t.setText(text); t.setTextColor(color); t.setTextSize(sp);
        t.setFontFeatureSettings("kern");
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
                GradientDrawable normal=shape(accent?BLUE:SECONDARY,24);
                android.graphics.drawable.StateListDrawable states=new android.graphics.drawable.StateListDrawable();
                states.addState(new int[]{-android.R.attr.state_enabled},shape(HIGH,24));
                states.addState(new int[]{},new RippleDrawable(ColorStateList.valueOf(lightTheme?0x18000000:0x30ffffff),normal,shape(Color.WHITE,24)));
                b.setTextColor(new ColorStateList(new int[][]{new int[]{-android.R.attr.state_enabled},new int[]{}},new int[]{MUTED,accent?ON_BLUE:TEXT}));b.setBackground(states);
            }catch(RuntimeException|LinkageError failure){startupWarning("button appearance",failure);b.setBackground(shape(accent?BLUE:SECONDARY,24));}
        }
        b.setElevation(0); b.setStateListAnimator(null); b.setOnClickListener(action); return b;
    }
    private void spacer(LinearLayout parent, int height) { parent.addView(new View(this), fill(height)); }
    private void pad(LinearLayout l, int n) { l.setPadding(dp(n),dp(n),dp(n),dp(n)); }

    private void base() {
        root = column(); root.setBackgroundColor(BG); setContentView(root);applySystemBars();
    }
    private void destroyBrowser() {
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
    }

    private Button iconButton(String glyph, String description, View.OnClickListener action) {
        Button b=button(glyph,false,action);b.setTextSize(20);b.setPadding(0,0,0,0);
        b.setContentDescription(description);b.setBackground(buttonBg(Color.TRANSPARENT,24));return b;
    }
    private void rule(LinearLayout parent) {
        View divider = new View(this); divider.setBackgroundColor(DIVIDER);
        parent.addView(divider,new LinearLayout.LayoutParams(-1,dp(1)));
    }
    private void sectionLabel(LinearLayout parent,String text) {
        TextView title=label(text,12,MUTED);title.setPadding(dp(2),dp(12),0,dp(7));parent.addView(title);
    }
    private void compactEntry(LinearLayout parent,String mark,String title,String sub,View.OnClickListener action) {
        LinearLayout line=row();line.setPadding(dp(12),dp(8),dp(12),dp(8));
        line.setMinimumHeight(dp(58));line.setBackground(buttonBg(PANEL,16));
        TextView symbol=label(mark,21,BLUE);symbol.setGravity(Gravity.CENTER);
        line.addView(symbol,new LinearLayout.LayoutParams(dp(34),dp(36)));
        LinearLayout words=column();words.setPadding(dp(10),0,0,0);
        words.addView(strong(title,15,TEXT));words.addView(label(sub,12,MUTED));
        line.addView(words,grow());TextView arrow=label("›",22,MUTED);line.addView(arrow);
        line.setClickable(true);line.setFocusable(true);line.setContentDescription(title);line.setOnClickListener(action);
        parent.addView(line,fill(-2));
    }
    private void showWorkspaces(String message) {
        generation++; busy=false;clearSettingsPage(false);refreshModelsPending=false;destroyBrowser();base();
        LinearLayout bar=row();bar.setPadding(dp(14),dp(6),dp(6),dp(6));
        ImageView icon=new ImageView(this);icon.setImageResource(R.drawable.ic_accord);
        bar.addView(icon,new LinearLayout.LayoutParams(dp(26),dp(26)));
        TextView name=strong("AccordCode",18,TEXT);name.setPadding(dp(9),0,0,0);bar.addView(name,grow());
        Button menu=iconButton("⚙","AccordCode settings",v->showAppMenu());
        bar.addView(menu,new LinearLayout.LayoutParams(dp(44),dp(44)));
        root.addView(bar,fill(52));rule(root);
        ScrollView scroll=new ScrollView(this);scroll.setFillViewport(false);
        LinearLayout body=column();body.setPadding(dp(14),dp(14),dp(14),dp(20));scroll.addView(body,fill(-2));
        LinearLayout heading=row();heading.addView(strong("Workspaces",22,TEXT),grow());
        Button add=button("+ Add",false,v->showAddMenu());heading.addView(add,new LinearLayout.LayoutParams(dp(84),dp(44)));
        body.addView(heading);spacer(body,8);
        status=label(message,13,message.isEmpty()?MUTED:RED);status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setVisibility(message.isEmpty()?View.GONE:View.VISIBLE);body.addView(status,fill(-2));
        if(availableUpdate!=null){body.addView(button("Android update · "+availableUpdate.tag,false,v->showUpdateResult(availableUpdate)),fill(44));spacer(body,6);}
        if(entries.length()>0){
            sectionLabel(body,"RECENT");
            for(int i=0;i<entries.length();i++){JSONObject item=entries.optJSONObject(i);if(item==null)continue;addWorkspaceRow(body,item);spacer(body,5);}
            spacer(body,4);
        }
        sectionLabel(body,"CONNECT");
        compactEntry(body,"▣","This phone",vm.ready?"Linux running":vm.installed()?"Start local Linux":"Install Linux automatically",v->showLinuxHelp());
        spacer(body,5);
        compactEntry(body,"⇄","Pair with PC or VPS","Connect to your Linux engine",v->addProject(null,true));
        root.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
    }

    private void showAddMenu() {
        new AlertDialog.Builder(this).setTitle("Add workspace").setItems(
            new String[]{"Set up Linux on this phone","Connect running phone engine","Pair with PC or VPS"},
            (d,which)->{if(which==0)showLinuxHelp();else addProject(null,which==2);})
            .setNegativeButton("Cancel",null).show();
    }

    private void addWorkspaceRow(LinearLayout body, JSONObject item) {
        String name=item.optString("name","Workspace"),origin=item.optString("origin","");
        boolean local=!ConnectionPolicy.paired(origin,item.optString("role"));
        boolean pending="pending".equals(item.optString("status"));
        LinearLayout card=row();card.setBackground(buttonBg(PANEL,16));card.setPadding(dp(10),dp(7),dp(3),dp(7));
        TextView symbol=label(local?"▣":"⇄",20,pending?MUTED:BLUE);symbol.setGravity(Gravity.CENTER);
        card.addView(symbol,new LinearLayout.LayoutParams(dp(32),dp(36)));
        LinearLayout words=column();words.setPadding(dp(8),0,0,0);
        TextView title=strong(name,15,TEXT);title.setMaxLines(1);title.setEllipsize(TextUtils.TruncateAt.END);words.addView(title);
        TextView detail=label(pending?"Awaiting approval":local?"Phone Linux":origin,12,MUTED);
        detail.setMaxLines(1);detail.setEllipsize(TextUtils.TruncateAt.END);words.addView(detail);
        words.setFocusable(true);words.setClickable(true);words.setOnClickListener(v->openProject(item));words.setContentDescription("Open "+name);
        words.setMinimumHeight(dp(44));words.setGravity(Gravity.CENTER_VERTICAL);card.addView(words,grow());
        card.addView(iconButton("›","Open workspace "+name,v->openProject(item)),new LinearLayout.LayoutParams(dp(42),dp(44)));
        card.addView(iconButton("⋮","Manage "+name,v->workspaceOptions(item)),new LinearLayout.LayoutParams(dp(42),dp(44)));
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
        e.setPadding(dp(12),dp(9),dp(12),dp(9)); e.setBackground(shape(HIGH,12));
        e.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        if (secret) e.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        return e;
    }

    private void addProject(JSONObject existing, boolean pairing) {
        LinearLayout fields=column();fields.setPadding(dp(18),dp(12),dp(18),dp(8));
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
                String engineVersion=api.verifyServer().optString("version","unknown");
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
    private Runnable settingsBack;
    private EditText settingsKey;
    private int settingsEpoch;
    private boolean settingsSecure;
    private boolean refreshModelsPending;
    private final ExecutorService connectionWorker=Executors.newSingleThreadExecutor();

    private boolean canManageProviders(Endpoint endpoint,String token){
        return endpoint!=null&&endpoint.local&&vm!=null&&vm.ready&&!vm.stopping&&token!=null&&token.equals(vm.token);
    }
    private void clearSettingsPage(boolean refresh){
        settingsEpoch++;
        if(harnessTerminal!=null){harnessTerminal.close();harnessTerminal=null;}
        if(settingsKey!=null){settingsKey.setText("");settingsKey=null;}
        if(settingsSecure){getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);settingsSecure=false;}
        if(settingsPage!=null){
            android.view.inputmethod.InputMethodManager ime=(android.view.inputmethod.InputMethodManager)getSystemService(INPUT_METHOD_SERVICE);
            if(ime!=null)ime.hideSoftInputFromWindow(settingsPage.getWindowToken(),0);
            if(settingsPage.getParent() instanceof ViewGroup)((ViewGroup)settingsPage.getParent()).removeView(settingsPage);
            settingsPage=null;settingsBack=null;
            if(root!=null)root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_AUTO);
        }
        if(refresh&&refreshModelsPending&&browser!=null){
            browser.evaluateJavascript("window.dispatchEvent(new Event('accordcode:connections-changed'))",null);
            refreshModelsPending=false;
        }
    }
    private LinearLayout settingsScreen(String title,Runnable back,boolean secure){
        clearSettingsPage(false);
        settingsPage=column();settingsPage.setBackgroundColor(BG);settingsPage.setClickable(true);
        settingsPage.setFocusableInTouchMode(true);settingsPage.setElevation(dp(24));settingsBack=back;
        if(secure){getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);settingsSecure=true;}
        root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        addContentView(settingsPage,new ViewGroup.LayoutParams(-1,-1));
        LinearLayout bar=row();bar.setPadding(dp(4),0,dp(14),0);
        bar.addView(iconButton("‹","Back",v->{if(settingsBack!=null)settingsBack.run();}),new LinearLayout.LayoutParams(dp(48),dp(48)));
        bar.addView(strong(title,22,TEXT),grow());
        settingsPage.addView(bar,fill(56));
        LinearLayout body=column();body.setPadding(dp(16),dp(8),dp(16),dp(20));
        ScrollView scroller=new ScrollView(this);scroller.setFillViewport(false);scroller.setClipToPadding(false);scroller.addView(body,fill(-2));
        settingsPage.addView(scroller,new LinearLayout.LayoutParams(-1,0,1));
        settingsPage.requestFocus();
        return body;
    }
    private void settingsRow(LinearLayout body,String title,String subtitle,Runnable action){
        LinearLayout line=row();line.setPadding(dp(4),dp(10),dp(4),dp(10));line.setMinimumHeight(dp(58));
        line.setBackground(buttonBg(Color.TRANSPARENT,24));
        LinearLayout words=column();words.addView(strong(title,15,TEXT));
        if(!subtitle.isEmpty()){TextView info=label(subtitle,12,MUTED);info.setMaxLines(2);words.addView(info);}
        line.addView(words,grow());
        line.addView(label("›",20,MUTED));line.setClickable(true);line.setFocusable(true);line.setContentDescription(title);
        line.setOnClickListener(v->action.run());body.addView(line,fill(-2));
    }
    private void showSettings(Endpoint endpoint,String token,String details,Runnable refresh){
        LinearLayout body=settingsScreen("Settings",()->clearSettingsPage(true),false);
        sectionLabel(body,"WORK");
        boolean providers=canManageProviders(endpoint,token);
        boolean remote=endpoint!=null&&!endpoint.local;
        settingsRow(body,"Model connections",providers?"Add, edit or verify providers":remote?"Managed by your PC/VPS":"Start local Linux to manage providers",()->{
            if(canManageProviders(endpoint,token))showProviderList(endpoint,token,"",false,()->showSettings(endpoint,token,details,refresh));
            else if(remote)Toast.makeText(this,"Edit providers on the server that owns this workspace.",Toast.LENGTH_LONG).show();
            else {clearSettingsPage(true);showLinuxHelp();}
        });
        if(!remote)settingsRow(body,"Harnesses",providers?"Codex · Claude Code · OpenCode":"Start local Linux to manage optional clients",()->{
            if(canManageProviders(endpoint,token))showHarnesses(endpoint,token,()->showSettings(endpoint,token,details,refresh));
            else {clearSettingsPage(true);showLinuxHelp();}
        });
        if(!details.isEmpty())settingsRow(body,"Workspace",details,()->{
            if(refresh!=null){clearSettingsPage(true);refresh.run();}
        });
        settingsRow(body,"Linux runtime",vm.ready?"Running":vm.installed()?"Installed":"Not installed",()->{clearSettingsPage(true);showLinuxHelp();});
        settingsRow(body,"Linux memory",memoryLabel(vm.memorySetting()),()->showMemorySettings(()->showSettings(endpoint,token,details,refresh)));
        spacer(body,10);sectionLabel(body,"APPEARANCE");
        String preference=StartupPrefs.theme(prefs.getAll());
        settingsRow(body,"Theme",preference.equals("dark")?"Dark":preference.equals("light")?"Light":"System",()->{
            String[] values={"system","light","dark"};String[] titles={"Use system theme","Light","Dark"};int selected=preference.equals("light")?1:preference.equals("dark")?2:0;
            new AlertDialog.Builder(this).setTitle("Theme").setSingleChoiceItems(titles,selected,(dialog,index)->{
                dialog.dismiss();if(values[index].equals(preference))return;
                prefs.edit().putString("android_theme",values[index]).apply();clearSettingsPage(false);recreate();
            }).setNegativeButton("Cancel",null).show();
        });
        spacer(body,10);sectionLabel(body,"APP");
        settingsRow(body,"Check for updates","AccordCode "+appVersion(),()->checkUpdates(true));
        if(compatibilityUi)settingsRow(body,"Restore normal appearance","Turn off temporary compatibility mode",()->{prefs.edit().remove("startup_compatibility_ui").apply();clearSettingsPage(false);recreate();});
        Switch daily=new Switch(this);daily.setText("Daily update check");daily.setTextColor(TEXT);daily.setTextSize(15);
        daily.setPadding(dp(4),dp(8),dp(4),dp(8));daily.setChecked(StartupPrefs.bool(prefs.getAll(),"daily_update_check",true));
        daily.setOnCheckedChangeListener((v,checked)->prefs.edit().putBoolean("daily_update_check",checked).apply());
        body.addView(daily,fill(54));
    }
    private String memoryLabel(int mib){
        return mib==0?"Automatic":mib>=1024&&mib%1024==0?(mib/1024)+" GiB":mib+" MiB";
    }
    private void showMemorySettings(Runnable back){
        LinearLayout body=settingsScreen("Linux memory",back,false);
        int selected=vm.memorySetting(),max=vm.maximumSafeMemory();
        TextView budget=label("Phone memory budget · up to "+max+" MiB",14,MUTED);body.addView(budget);spacer(body,6);
        body.addView(label("Linux checks free memory and reserves RAM for Android before every start. More memory does not change CPU settings.",13,MUTED));spacer(body,10);
        body.addView(label("Claude Code needs at least 4 GiB of guest memory. Devices without enough safe RAM cannot run it.",13,MUTED));spacer(body,14);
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
            RadioButton radio=new RadioButton(this);radio.setText(option==0?"Automatic (default)":memoryLabel(option)+(option>=4096?"  ·  Claude target (checked at start)":""));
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
        Button add=button("+ Add",true,v->showProviderEditor(endpoint,token,null,back));heading.addView(add,new LinearLayout.LayoutParams(dp(84),dp(44)));
        body.addView(heading);spacer(body,6);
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
                if(data==null){providerNotice(info,error,true);list.addView(button("Retry",false,v->showProviderList(endpoint,token,"",false,back)),fill(44));return;}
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
                    });rule(list);
                }
            });
        });
    }
    private void formField(LinearLayout body,String title,View field){
        TextView caption=label(title,12,MUTED);body.addView(caption);spacer(body,4);body.addView(field,fill(48));spacer(body,12);
    }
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
        Spinner protocol=new Spinner(this);protocol.setBackground(shape(HIGH,12));protocol.setPadding(dp(12),0,dp(8),0);
        ArrayAdapter<String> adapter=new ArrayAdapter<>(this,android.R.layout.simple_spinner_item,ProviderForm.LABELS);adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);protocol.setAdapter(adapter);
        int selected=existing?ProviderForm.protocolIndex(profile.optString("protocol")):0;
        protocol.setSelection(Math.max(0,selected));protocol.setContentDescription("Protocol");
        LinearLayout choice=row();choice.setBackground(shape(HIGH,12));choice.addView(protocol,new LinearLayout.LayoutParams(0,-1,1));
        TextView caret=label("▾",18,MUTED);caret.setPadding(0,0,dp(14),0);choice.addView(caret);caret.setOnClickListener(v->protocol.performClick());
        if(!existing){
            TextView presetLabel=label("Provider preset",12,MUTED);body.addView(presetLabel);spacer(body,4);
            LinearLayout presets=row();Button deepseek=button("DeepSeek",false,v->{
                key.setText("");name.setText("DeepSeek");baseUrl.setText("https://api.deepseek.com");
                models.setText("deepseek-flash, deepseek-v4-pro");protocol.setSelection(0);
            });
            Button custom=button("Custom",false,v->{
                key.setText("");name.setText("");baseUrl.setText("");models.setText("");protocol.setSelection(0);
            });
            presets.addView(deepseek,new LinearLayout.LayoutParams(0,dp(48),1));presets.addView(new View(this),new LinearLayout.LayoutParams(dp(8),1));
            presets.addView(custom,new LinearLayout.LayoutParams(0,dp(48),1));body.addView(presets,fill(-2));spacer(body,14);
        }
        formField(body,"Name",name);formField(body,"Protocol",choice);formField(body,"API endpoint",baseUrl);formField(body,"Model IDs · comma-separated",models);formField(body,"API key",key);
        TextView hint=label(existing?"Changing the API origin requires a new key. The saved key stays private.":"The API key is saved only in the Linux keyring.",12,MUTED);body.addView(hint);spacer(body,8);
        TextView outcome=label("",13,MUTED);outcome.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);body.addView(outcome,fill(-2));
        LinearLayout footer=row();footer.setPadding(dp(16),dp(8),dp(16),dp(12));footer.setBackgroundColor(PANEL);
        Button cancel=button("Cancel",false,v->listBack.run());Button saveButton=button("Save & verify",true,v->{});
        footer.addView(cancel,new LinearLayout.LayoutParams(0,dp(48),1));View gap=new View(this);footer.addView(gap,new LinearLayout.LayoutParams(dp(8),1));
        footer.addView(saveButton,new LinearLayout.LayoutParams(0,dp(48),2));settingsPage.addView(footer,fill(-2));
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
                String inputKey=ProviderForm.key(key.getText().toString(),existing);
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
    private final java.util.Map<String,String> harnessJobs=new java.util.HashMap<>();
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
        LinearLayout card=column();card.setBackground(shape(PANEL,16));pad(card,14);spacer(list,8);list.addView(card,fill(-2));
        LinearLayout heading=row();heading.addView(strong(title,16,TEXT),grow());
        TextView badge=label(managed?"Installed":external?"External":"Not installed",12,managed?GREEN:MUTED);heading.addView(badge);card.addView(heading);spacer(card,4);
        if(!version.isEmpty())card.addView(label("Version "+version,12,MUTED));
        String provenance=item.optString("provenance");if(!provenance.isEmpty()&&managed)card.addView(label(provenance,12,MUTED));
        if(!memoryOk){int required=item.optInt("minimum_guest_mib",0);card.addView(label("Requires "+required+" MiB guest RAM",13,RED));
            spacer(card,6);card.addView(button("Linux memory settings",false,v->showMemorySettings(()->showHarnesses(endpoint,token,back))),fill(48));}

        TextView progress=label("",13,MUTED);progress.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);card.addView(progress,fill(-2));progress.setVisibility(View.GONE);
        if(external){card.addView(label("Installed outside AccordCode; manage in your own Linux terminal.",12,MUTED));return;}
        if(!managed&&!state.equals("not_installed")){card.addView(label("Client status unavailable.",12,MUTED));return;}
        LinearLayout actions=row();spacer(card,8);card.addView(actions,fill(-2));
        if(canLaunch){
            Button run=button("Open",true,v->showHarnessTerminal(endpoint,token,client,"run",back));
            Button login=button("Login",false,v->showHarnessTerminal(endpoint,token,client,"login",back));
            actions.addView(run,new LinearLayout.LayoutParams(0,dp(48),1));actions.addView(new View(this),new LinearLayout.LayoutParams(dp(6),1));
            actions.addView(login,new LinearLayout.LayoutParams(0,dp(48),1));
        }
        String verb=managed?"Update":"Install";
        String downloadEstimate=client.equals("codex")?"about 200 MB":client.equals("claude")?"about 350 MB":"about 130 MB";
        Button install=button(verb,!managed,v->{
            new AlertDialog.Builder(this).setTitle(verb+" "+title+"?")
                .setMessage("Downloads the official verified client into your private Linux environment (recent releases "+downloadEstimate+", size may vary). Requires 2 GiB free guest disk; Wi-Fi recommended. Your subscription or API access remains separate. No credentials are copied.")
                .setNegativeButton("Cancel",null).setPositiveButton(verb,(d,w)->startHarnessJob(endpoint,token,client,managed?"update":"install",back,progress,card,request))
                .show();
        });
        if(memoryOk||managed){
            if(canLaunch){spacer(card,6);card.addView(install,fill(48));}
            else actions.addView(install,new LinearLayout.LayoutParams(-1,dp(48)));
        }
        String existing=harnessJobs.get(client);
        if(existing!=null){setHarnessEnabled(card,false);attachHarnessJob(endpoint,token,client,existing,back,progress,card,request);}
    }
    private void setHarnessEnabled(View view,boolean enabled){
        if(view instanceof Button)view.setEnabled(enabled);
        if(view instanceof ViewGroup){ViewGroup group=(ViewGroup)view;for(int i=0;i<group.getChildCount();i++)setHarnessEnabled(group.getChildAt(i),enabled);}
    }
    private void startHarnessJob(Endpoint endpoint,String token,String client,String action,Runnable back,TextView progress,LinearLayout card,int request){
        setHarnessEnabled(card,false);progress.setVisibility(View.VISIBLE);progress.setTextColor(MUTED);progress.setText("Starting…");
        harnessWorker.execute(()->{
            String id=null;try{
                if(!canManageProviders(endpoint,token))throw new IOException();
                id=new HarnessApi(endpoint,token).install(client,action);
            }catch(Exception ignored){}
            final String job=id;
            runOnUiThread(()->{
                if(job!=null)harnessJobs.put(client,job);
                if(request!=settingsEpoch||isDestroyed())return;
                if(job==null){setHarnessEnabled(card,true);providerNotice(progress,"Could not start installation.",true);}
                else attachHarnessJob(endpoint,token,client,job,back,progress,card,request);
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
        pollHarnessJob(endpoint,token,client,id,back,progress,card,cancel,request);
    }
    private void pollHarnessJob(Endpoint endpoint,String token,String client,String id,Runnable back,TextView progress,LinearLayout card,Button cancel,int request){
        if(request!=settingsEpoch||isDestroyed())return;
        progress.setVisibility(View.VISIBLE);progress.setTextColor(MUTED);progress.setText("Installing or updating…");
        harnessWorker.execute(()->{
            JSONObject result=null;try{if(canManageProviders(endpoint,token))result=new HarnessApi(endpoint,token).job(id);}catch(Exception ignored){}
            final JSONObject status=result;
            runOnUiThread(()->{
                if(request!=settingsEpoch||isDestroyed())return;
                if(status==null){
                    providerNotice(progress,"Cannot check progress. Reopen Harnesses to check again.",true);
                    return;
                }
                String state=status.optString("state");
                if("running".equals(state)){
                    String text=status.optString("progress","Installing or updating…");progress.setText(text);
                    ui.postDelayed(()->pollHarnessJob(endpoint,token,client,id,back,progress,card,cancel,request),1800);
                }else{
                    harnessJobs.remove(client);
                    if("done".equals(state)){Toast.makeText(this,HarnessPolicy.name(client)+" ready",Toast.LENGTH_SHORT).show();showHarnesses(endpoint,token,back);}
                    else{cancel.setVisibility(View.GONE);providerNotice(progress,"Installation failed or was cancelled. Retry when ready.",true);setHarnessEnabled(card,true);}
                }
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
        for(int i=0;i<names.length;i++){final String code=codes[i];Button key=button(names[i],false,v->terminal.sendKey(code));LinearLayout.LayoutParams params=new LinearLayout.LayoutParams(-2,dp(44));params.setMargins(0,0,dp(4),0);shortcuts.addView(key,params);}
        Button select=button("Select output",false,v->terminal.selectOutput());shortcuts.addView(select,new LinearLayout.LayoutParams(-2,dp(44)));
        Button copy=button("Copy selection",false,v->terminal.copySelection(this));shortcuts.addView(copy,new LinearLayout.LayoutParams(-2,dp(44)));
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
        LinearLayout workBar=row(); workBar.setBackgroundColor(PANEL);workBar.setPadding(dp(6),0,dp(6),0);
        Button back=iconButton("‹","Workspaces",v->showWorkspaces(""));
        workBar.addView(back,new LinearLayout.LayoutParams(dp(48),dp(44)));
        LinearLayout title=column(); title.setPadding(dp(10),0,dp(4),0);
        TextView name=strong(item.optString("name"),15,TEXT);name.setMaxLines(1);name.setEllipsize(TextUtils.TruncateAt.END);title.addView(name);
        String permissions=sandbox.equals("read-only")?"Read-only":role.equals("admin")?"Admin":files?"Confirm edits":"Read-only";
        TextView metadata=label((ConnectionPolicy.paired(endpoint.origin,role)?"Remote Linux":"Phone Linux")+"  ·  "+permissions,11,GREEN);
        metadata.setMaxLines(1);metadata.setEllipsize(TextUtils.TruncateAt.END);title.addView(metadata);workBar.addView(title,grow());
        Button more=iconButton("⚙","Settings",v->showSettings(endpoint,token,"Engine "+engineVersion+" · "+permissions,()->{
            showWorkspaces("");openProject(item);
        }));
        workBar.addView(more,new LinearLayout.LayoutParams(dp(48),dp(44)));
        root.addView(workBar,fill(48));

        browserEndpoint = endpoint;
        WebView web = new WebView(this);
        browser = web; web.setBackgroundColor(BG);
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
                    if("accordcode://connections".equals(target)&&role.equals("admin")&&canManageProviders(endpoint,token))
                        showProviderList(endpoint,token,"",false,()->clearSettingsPage(true));
                    else if("accordcode://linux".equals(target))showLinuxHelp();
                }
                return true;
            }
            @Override public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest req) {
                if(endpoint.contains(req.getUrl().toString())) return null;
                return new WebResourceResponse("text/plain","UTF-8",403,"Blocked origin",java.util.Collections.emptyMap(),new ByteArrayInputStream(new byte[0]));
            }
            @Override public void onPageFinished(WebView v,String url) {
                if(endpoint.contains(url)&&browser==v) {
                    // Exact packaged mobile stylesheet, scoped to Android so desktop is unaffected.
                    String providerClass=role.equals("admin")&&canManageProviders(endpoint,token)?"document.body.classList.add('android-native');":"";
                    v.evaluateJavascript("(function(){document.documentElement.classList.add('android-app');document.body.classList.add('android-app');document.documentElement.dataset.androidTheme='"+(lightTheme?"light":"dark")+"';"+providerClass+
                        "if(document.getElementById('accord-android-style'))return;const s=document.createElement('style');s.id='accord-android-style';s.textContent="+JSONObject.quote(mobileStyle)+";document.head.append(s);})()",null);
                }
            }
            @Override public boolean onRenderProcessGone(WebView v, RenderProcessGoneDetail detail) {
                // Renderer is already dead. Never send JS or callbacks to it; clear only this view.
                boolean wasCurrent = browser == v;
                if (wasCurrent) {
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
        updateChecking=true; updateManualRequested=manual;prefs.edit().putLong("last_update_check_ms",System.currentTimeMillis()).apply();
        if(manual)Toast.makeText(this,"Checking official Android releases…",Toast.LENGTH_SHORT).show();
        updateWorker.execute(()->{
            Updates.Release latest=null; boolean success=false;
            try{latest=Updates.findLatest();success=true;}catch(Exception ignored){}
            final Updates.Release release=latest;final boolean verified=success;
            runOnUiThread(()->{
                if(isFinishing()||isDestroyed())return;
                updateChecking=false;boolean showDialog=updateManualRequested;updateManualRequested=false;
                ReleaseVersion installed=ReleaseVersion.parse(appVersion());
                availableUpdate=(verified&&release!=null&&installed!=null&&release.version.compareTo(installed)>0)?release:null;
                if(showDialog){
                    if(!verified)new AlertDialog.Builder(this).setTitle("Update check unavailable")
                        .setMessage("Could not verify official GitHub release metadata. Installed Android app: "+appVersion()+". The Linux engine is updated separately.")
                        .setPositiveButton("Close",null).show();
                    else showUpdateResult(release);
                }else if(availableUpdate!=null&&browser==null&&!busy)setStatus("Android update available: "+availableUpdate.tag+". Open settings to review.",BLUE);
            });
        });
    }
    private void showUpdateResult(Updates.Release release){
        ReleaseVersion installed=ReleaseVersion.parse(appVersion());
        boolean newer=release!=null&&installed!=null&&release.version.compareTo(installed)>0;
        String message="Installed Android app: "+appVersion()+"\nLinux engine updates separately.\n\n";
        if(release==null)message+="No official Android APK was found in the recent GitHub releases. This is not an up-to-date result.";
        else if(installed==null)message+="Official Android release: "+release.tag+". Installed version could not be compared.";
        else message+=(newer?"Update available: ":"Newest official Android APK: ")+release.tag+"\n"+release.asset+
            (release.digest.isEmpty()?"":"\nGitHub asset digest: "+release.digest)+
            (newer?"\n\nYour browser will open the official release page. Android verifies the APK signature when updating. Nothing is installed automatically.":"");
        boolean localActive=vm.busy||vm.ready||vm.stopping;
        if(release!=null&&localActive)message+="\n\nStop local Linux before installing an APK update so Android cannot interrupt writes to its virtual disk.";
        AlertDialog.Builder dialog=new AlertDialog.Builder(this).setTitle(newer?"Android update available":"Android update check")
            .setMessage(message).setNegativeButton("Close",null);
        if(release!=null)dialog.setPositiveButton(localActive?"Stop Linux first":"Open official release",(d,w)->{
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

    private boolean hasTermux(){return getPackageManager().getLaunchIntentForPackage(LinuxSetup.PACKAGE)!=null;}
    private void openOfficialTermux(){
        try{startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(LinuxSetup.INSTALL_PAGE)));}
        catch(ActivityNotFoundException e){Toast.makeText(this,"No browser available.",Toast.LENGTH_LONG).show();}
    }
    private void openTermux(){
        Intent launch=getPackageManager().getLaunchIntentForPackage(LinuxSetup.PACKAGE);
        if(launch==null){openOfficialTermux();return;}startActivity(launch);
    }
    private void copySetupCommand(){
        ClipboardManager clip=(ClipboardManager)getSystemService(Context.CLIPBOARD_SERVICE);
        if(clip!=null){clip.setPrimaryClip(ClipData.newPlainText("AccordCode Linux setup",LinuxSetup.COMMAND));
            Toast.makeText(this,"Setup command copied. Paste it in Termux.",Toast.LENGTH_LONG).show();}
        openTermux();
    }
    private void checkPhoneEngine(){
        final TextView target=linuxStatus;if(target==null)return;
        target.setTextColor(MUTED);target.setText("Checking local engine…");
        worker.execute(()->{
            boolean ready=false;
            try{new ApiClient(Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN)).verifyServer();ready=true;}catch(Exception ignored){}
            final boolean running=ready;
            runOnUiThread(()->{
                if(target!=linuxStatus||linuxDialog==null||!linuxDialog.isShowing())return;
                target.setTextColor(running?GREEN:MUTED);target.setText(running?"Engine is ready. Connect with the token printed in Termux.":"Engine not running yet. Finish setup in Termux.");
            });
        });
    }
    private void showManualLinuxHelp(){
        if(linuxDialog!=null&&linuxDialog.isShowing())return;
        LinearLayout box=column();box.setPadding(dp(18),dp(10),dp(18),dp(8));
        boolean installed=hasTermux();
        box.addView(label("1  Termux",12,MUTED));spacer(box,5);
        box.addView(strong(installed?"Installed":"Install Termux",15,TEXT));spacer(box,5);
        if(!installed){
            box.addView(button("Official installation",true,v->openOfficialTermux()),fill(46));spacer(box,5);
            box.addView(button("I installed Termux",false,v->{linuxDialog.dismiss();showManualLinuxHelp();}),fill(44));
        }
        spacer(box,10);rule(box);spacer(box,10);
        box.addView(label("2  Linux runtime",12,MUTED));spacer(box,5);
        box.addView(label("Downloads verified Debian/AccordCode runtime into Termux private storage. Existing projects are retained.",13,MUTED));spacer(box,8);

        Button copy=button("Copy command & open Termux",false,v->copySetupCommand());copy.setEnabled(installed);box.addView(copy,fill(44));spacer(box,5);
        TextView details=label("Fixed command · expand to review",12,BLUE);details.setClickable(true);details.setFocusable(true);box.addView(details,fill(38));
        TextView command=label(LinuxSetup.COMMAND,12,TEXT);command.setTypeface(Typeface.MONOSPACE);command.setTextIsSelectable(true);
        command.setVisibility(View.GONE);details.setOnClickListener(v->command.setVisibility(command.getVisibility()==View.GONE?View.VISIBLE:View.GONE));box.addView(command,fill(-2));
        spacer(box,10);rule(box);spacer(box,10);
        box.addView(label("3  Connect",12,MUTED));spacer(box,4);
        linuxStatus=label(installed?"Start Linux, complete the keyring prompt, then return to AccordCode.":"Install Termux first.",13,MUTED);linuxStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);box.addView(linuxStatus);
        spacer(box,7);box.addView(button("Check engine",false,v->checkPhoneEngine()),fill(44));spacer(box,5);
        box.addView(button("Paste token & connect",true,v->{linuxDialog.dismiss();addProject(null,false);}),fill(46));
        ScrollView wrapper=new ScrollView(this);wrapper.addView(box);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle("Linux on this phone").setView(wrapper).setNegativeButton("Close",null).create();
        linuxDialog=dialog;dialog.setOnDismissListener(v->{if(linuxDialog==dialog){linuxDialog=null;linuxStatus=null;}});
        dialog.show();if(installed)checkPhoneEngine();
    }

    private void showLinuxHelp(){
        if(linuxDialog!=null&&linuxDialog.isShowing())return;
        LinearLayout box=column();box.setPadding(dp(20),dp(12),dp(20),dp(10));
        box.addView(strong("Private Linux workspace",19,TEXT));
        spacer(box,6);box.addView(label("Debian ARM64 runs on this phone. AccordCode installs and starts automatically. No Termux, root or separate app needed.",13,MUTED));
        if(vm.existingLegacy()){spacer(box,6);box.addView(label("Your existing preview Linux environment is preserved. Updating the Android app does not replace its Linux disk or installed engine.",12,MUTED));}
        spacer(box,14);linuxStatus=label(vm.available()?vm.status:"Embedded Linux is not available in this build or on this device.",13,vm.available()?TEXT:RED);box.addView(linuxStatus);
        ProgressBar progress=new ProgressBar(this,null,android.R.attr.progressBarStyleHorizontal);progress.setMax(100);box.addView(progress,fill(8));
        spacer(box,12);
        Button primary=button(vm.installed()?"Start Linux":"Install Linux",true,v->{});
        box.addView(primary,fill(48));spacer(box,6);
        Button stop=button("Stop Linux",false,v->new Thread(()->vm.stop(),"linux-stop-ui").start());box.addView(stop,fill(44));spacer(box,6);
        Button repair=button("Repair Linux bootstrap",false,v->{});box.addView(repair,fill(44));spacer(box,6);
        Button diagnostics=button("Copy Linux diagnostics",false,v->{
            ClipboardManager clip=(ClipboardManager)getSystemService(CLIPBOARD_SERVICE);
            if(clip!=null)clip.setPrimaryClip(ClipData.newPlainText("AccordCode Linux boot",vm.bootDiagnosticsText()));
        });box.addView(diagnostics,fill(44));spacer(box,6);
        Button notificationSettings=button("Enable status & Stop in notifications",false,v->openNotificationSettings());box.addView(notificationSettings,fill(44));spacer(box,6);
        TextView backgroundHint=label("Android currently restricts background activity for this app. Review its battery settings if Linux stops unexpectedly.",13,MUTED);
        backgroundHint.setVisibility(View.GONE);box.addView(backgroundHint,fill(-2));
        Button powerSettings=button("Open Android app settings",false,v->openAppSettings());powerSettings.setVisibility(View.GONE);box.addView(powerSettings,fill(44));
        Button fallback=button("Manual Termux setup (optional)",false,v->{linuxDialog.dismiss();showManualLinuxHelp();});box.addView(fallback,fill(44));
        ScrollView runtimeScroll=new ScrollView(this);runtimeScroll.addView(box);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle("This phone").setView(runtimeScroll).setNegativeButton("Close",null).create();
        linuxDialog=dialog;final boolean[] autoOpen={false};
        repair.setOnClickListener(v->new AlertDialog.Builder(this).setTitle("Repair Linux bootstrap?")
            .setMessage("Rebuild the verified Linux startup files from the packages already saved on this phone. Your virtual disk, projects and secure keyring will not be replaced. The original startup seed is kept until Linux starts successfully.")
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
            linuxStatus.setText(vm.available()?vm.status:"Embedded Linux is not available in this build or on this device.");
            progress.setVisibility((vm.busy||vm.stopping)?View.VISIBLE:View.GONE);progress.setIndeterminate(vm.percent<0);if(vm.percent>=0)progress.setProgress(vm.percent);
            primary.setEnabled(vm.available()&&!vm.stopping);primary.setText(vm.stopping?"Stopping…":vm.ready?"Open workspace":vm.busy?"Cancel / stop":vm.installed()?"Start Linux":"Install Linux");
            stop.setVisibility(vm.ready?View.VISIBLE:View.GONE);stop.setEnabled(!vm.stopping);
            repair.setVisibility(vm.canRepair()?View.VISIBLE:View.GONE);
            diagnostics.setVisibility(vm.hasBootDiagnostics()?View.VISIBLE:View.GONE);
            screenWake(dialog.getWindow(),screenForeground&&vm.setupActive());
            notificationSettings.setVisibility(notificationsEnabled()?View.GONE:View.VISIBLE);
            boolean restricted=backgroundRestricted();
            backgroundHint.setVisibility(restricted?View.VISIBLE:View.GONE);powerSettings.setVisibility(restricted?View.VISIBLE:View.GONE);
            if(vm.ready&&!vm.stopping&&autoOpen[0]){connectEmbedded(dialog);return;}
            ui.postDelayed(refresh[0],400);
        };
        dialog.setOnDismissListener(v->{ui.removeCallbacks(refresh[0]);if(linuxDialog==dialog){linuxDialog=null;linuxStatus=null;}});
        dialog.show();refresh[0].run();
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
        screenForeground=false;ui.removeCallbacks(setupScreenPulse);screenWake(getWindow(),false);
        if(linuxDialog!=null)screenWake(linuxDialog.getWindow(),false);
        super.onPause();
    }

    @Override public void onBackPressed() {
        if(settingsPage!=null){if(settingsBack!=null)settingsBack.run();return;}
        if(browser!=null)showWorkspaces("");else super.onBackPressed();
    }
    @Override protected void onDestroy() {
        generation++;ui.removeCallbacksAndMessages(null);clearSettingsPage(false);destroyBrowser();worker.shutdownNow();connectionWorker.shutdownNow();updateWorker.shutdownNow();super.onDestroy();
    }
}
