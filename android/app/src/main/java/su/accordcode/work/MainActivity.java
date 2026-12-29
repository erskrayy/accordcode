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
    private static final int BG = 0xff16181b, PANEL = 0xff1d2024, HIGH = 0xff292d32;
    private static final int TEXT = 0xffe4e6e9, MUTED = 0xffa4a9b1, BLUE = 0xffa8c7fa, ON_BLUE = 0xff062e6f;
    private static final int GREEN = 0xffa8d5b4, RED = 0xffffb4ab;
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

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().setStatusBarColor(BG);
        getWindow().setNavigationBarColor(BG);
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        prefs = getSharedPreferences("workspaces", MODE_PRIVATE);
        vm = EmbeddedLinux.get(this);
        try { entries = new JSONArray(prefs.getString("entries", "[]")); }
        catch (Exception ignored) { entries = new JSONArray(); }
        showWorkspaces("");
        openNotificationTarget(getIntent());
        if(prefs.getBoolean("daily_update_check",true)&&System.currentTimeMillis()-prefs.getLong("last_update_check_ms",0)>=86400000L) checkUpdates(false);
    }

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
        TextView t = label(text, sp, color); t.setTypeface(Typeface.DEFAULT, Typeface.BOLD); return t;
    }
    private GradientDrawable shape(int color, int radius) {
        GradientDrawable d = new GradientDrawable(); d.setColor(color); d.setCornerRadius(dp(radius)); return d;
    }
    private RippleDrawable buttonBg(int color, int radius) {
        return new RippleDrawable(ColorStateList.valueOf(0x28ffffff), shape(color,radius), shape(Color.WHITE,radius));
    }
    private Button button(String text, boolean accent, View.OnClickListener action) {
        Button b = new Button(this); b.setText(text); b.setAllCaps(false); b.setTextSize(14); b.setTypeface(Typeface.DEFAULT,Typeface.NORMAL);
        b.setMinHeight(dp(48)); b.setMinimumHeight(dp(48)); b.setMinWidth(dp(48)); b.setMinimumWidth(dp(48));
        b.setPadding(dp(12), dp(5), dp(12), dp(5)); b.setTextColor(accent ? ON_BLUE : TEXT);
        b.setBackground(buttonBg(accent ? BLUE : HIGH, 7)); b.setElevation(0); b.setStateListAnimator(null); b.setOnClickListener(action); return b;
    }
    private void spacer(LinearLayout parent, int height) { parent.addView(new View(this), fill(height)); }
    private void pad(LinearLayout l, int n) { l.setPadding(dp(n),dp(n),dp(n),dp(n)); }

    private void base() {
        root = column(); root.setBackgroundColor(BG); setContentView(root);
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
        b.setContentDescription(description);b.setBackground(buttonBg(Color.TRANSPARENT,6));return b;
    }
    private void rule(LinearLayout parent) {
        View divider = new View(this); divider.setBackgroundColor(0xff30343a);
        parent.addView(divider,new LinearLayout.LayoutParams(-1,dp(1)));
    }
    private void sectionLabel(LinearLayout parent,String text) {
        TextView title=label(text,12,MUTED);title.setPadding(dp(2),dp(12),0,dp(7));parent.addView(title);
    }
    private void compactEntry(LinearLayout parent,String mark,String title,String sub,View.OnClickListener action) {
        LinearLayout line=row();line.setPadding(dp(12),dp(8),dp(12),dp(8));
        line.setMinimumHeight(dp(58));line.setBackground(buttonBg(PANEL,7));
        TextView symbol=label(mark,21,BLUE);symbol.setGravity(Gravity.CENTER);
        line.addView(symbol,new LinearLayout.LayoutParams(dp(34),dp(36)));
        LinearLayout words=column();words.setPadding(dp(10),0,0,0);
        words.addView(strong(title,15,TEXT));words.addView(label(sub,12,MUTED));
        line.addView(words,grow());TextView arrow=label("›",22,MUTED);line.addView(arrow);
        line.setClickable(true);line.setFocusable(true);line.setContentDescription(title);line.setOnClickListener(action);
        parent.addView(line,fill(-2));
    }
    private void showWorkspaces(String message) {
        generation++; busy=false;destroyBrowser();base();
        LinearLayout bar=row();bar.setPadding(dp(14),dp(6),dp(6),dp(6));
        ImageView icon=new ImageView(this);icon.setImageResource(R.drawable.ic_accord);
        bar.addView(icon,new LinearLayout.LayoutParams(dp(26),dp(26)));
        TextView name=strong("AccordCode",18,TEXT);name.setPadding(dp(9),0,0,0);bar.addView(name,grow());
        Button menu=iconButton("⋮","AccordCode settings",v->showAppMenu());
        bar.addView(menu,new LinearLayout.LayoutParams(dp(44),dp(44)));
        root.addView(bar,fill(52));rule(root);
        ScrollView scroll=new ScrollView(this);scroll.setFillViewport(false);
        LinearLayout body=column();body.setPadding(dp(14),dp(14),dp(14),dp(20));scroll.addView(body,fill(-2));
        LinearLayout heading=row();heading.addView(strong("Workspaces",20,TEXT),grow());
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
        boolean local=origin.startsWith("http://127.0.0.1")||origin.startsWith("https://127.0.0.1");
        boolean pending="pending".equals(item.optString("status"));
        LinearLayout card=row();card.setBackground(buttonBg(PANEL,7));card.setPadding(dp(10),dp(7),dp(3),dp(7));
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
        new AlertDialog.Builder(this).setTitle(item.optString("name","Workspace"))
            .setItems(new String[]{"Edit connection", "Forget workspace"}, (d, which) -> {
                if (which == 0) {
                    boolean pair = "device".equals(item.optString("role"));
                    try{pair=pair||!Endpoint.parse(item.optString("origin")).local;}catch(Exception ignored){pair=true;}
                    addProject(item,pair);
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
                if(!ConnectionPolicy.supportsRole(!endpoint.local,endpoint,role))throw new IOException("Remote administrator tokens are not accepted. Pair this device instead.");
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
    private void showConnectionForm(JSONObject item,Endpoint endpoint,String token){
        if(!EmbeddedLinux.LOCAL_ID.equals(item.optString("id"))||!endpoint.local||vm.stopping||!vm.ready||!token.equals(vm.token))return;
        LinearLayout box=column();box.setPadding(dp(18),dp(12),dp(18),dp(8));
        box.addView(label("Connect a model provider. The API key stays in the private Linux keyring and is not passed to the web interface.",13,MUTED));spacer(box,10);
        EditText name=field("Connection name","",false),baseUrl=field("https://api.example.com/v1","",false);
        EditText models=field("model-id, another-model","",false),key=field("API key","",true);
        String[] labels={"OpenAI Chat Completions","OpenAI Responses","Anthropic Messages"};
        String[] values={"open_ai_chat_completions","open_ai_responses","anthropic_messages"};
        Spinner protocol=new Spinner(this);
        ArrayAdapter<String> adapter=new ArrayAdapter<>(this,android.R.layout.simple_spinner_dropdown_item,labels);protocol.setAdapter(adapter);
        box.addView(label("Name",12,MUTED));box.addView(name,fill(48));spacer(box,8);
        box.addView(label("Protocol",12,MUTED));box.addView(protocol,fill(48));spacer(box,8);
        box.addView(label("API endpoint",12,MUTED));box.addView(baseUrl,fill(48));spacer(box,8);
        box.addView(label("Model IDs (comma-separated)",12,MUTED));box.addView(models,fill(48));spacer(box,8);
        box.addView(label("API key",12,MUTED));box.addView(key,fill(48));spacer(box,8);
        TextView error=label("",12,RED);box.addView(error,fill(-2));
        ScrollView wrapper=new ScrollView(this);wrapper.addView(box);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle("Model connection").setView(wrapper).setNegativeButton("Later",null).setPositiveButton("Save & activate",null).create();
        dialog.setOnDismissListener(v->key.setText(""));
        dialog.show();dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->{
            try{
                String title=name.getText().toString().trim(),url=baseUrl.getText().toString().trim(),secret=key.getText().toString();
                java.net.URI parsed=java.net.URI.create(url);
                if(title.isEmpty()||title.length()>100||parsed.getHost()==null||parsed.getUserInfo()!=null||parsed.getFragment()!=null||parsed.getQuery()!=null||!("https".equalsIgnoreCase(parsed.getScheme())||"http".equalsIgnoreCase(parsed.getScheme()))||secret.isEmpty()||secret.length()>4096)
                    throw new IllegalArgumentException();
                if("http".equalsIgnoreCase(parsed.getScheme())){
                    error.setText("Use HTTPS for provider keys. HTTP endpoints require a trusted loopback service inside Linux.");
                    if(!"127.0.0.1".equals(parsed.getHost())&&!"localhost".equals(parsed.getHost())&&!"::1".equals(parsed.getHost()))return;
                }
                JSONArray ids=new JSONArray();
                for(String id:models.getText().toString().split(",")){String model=id.trim();if(!model.isEmpty())ids.put(model);}
                if(ids.length()==0||ids.length()>100)throw new IllegalArgumentException();
                if(!vm.ready||!token.equals(vm.token))throw new IllegalStateException();
                JSONObject body=new JSONObject().put("name",title).put("base_url",url).put("protocol",values[protocol.getSelectedItemPosition()]).put("model_ids",ids).put("api_key",secret);
                dialog.setCancelable(false);dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);error.setTextColor(MUTED);error.setText("Saving in Linux…");
                worker.execute(()->{
                    boolean saved=false;
                    try{if(vm.ready&&token.equals(vm.token)){JSONObject response=new ApiClient(endpoint).post("/desktop/connections",token,body);saved=response.optBoolean("active")&&!response.optString("id").isEmpty();}}
                    catch(Exception ignored){}
                    finally{body.remove("api_key");}
                    final boolean success=saved;
                    runOnUiThread(()->{
                        if(!dialog.isShowing()||isDestroyed())return;
                        if(success){key.setText("");dialog.dismiss();showWorkspaces("");openProject(item);}
                        else{dialog.setCancelable(true);dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(true);error.setTextColor(RED);error.setText("Could not save connection. Check fields and whether Linux is running.");}
                    });
                });
            }catch(Exception ex){error.setTextColor(RED);error.setText("Enter a name, valid API endpoint, model IDs and a key.");}
        });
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
        destroyBrowser(); base();
        LinearLayout workBar=row(); workBar.setBackgroundColor(PANEL);workBar.setPadding(dp(6),0,dp(6),0);
        Button back=iconButton("‹","Workspaces",v->showWorkspaces(""));
        workBar.addView(back,new LinearLayout.LayoutParams(dp(48),dp(44)));
        LinearLayout title=column(); title.setPadding(dp(10),0,dp(4),0);
        TextView name=strong(item.optString("name"),15,TEXT);name.setMaxLines(1);name.setEllipsize(TextUtils.TruncateAt.END);title.addView(name);
        String permissions=sandbox.equals("read-only")?"Read-only":role.equals("admin")?"Admin":files?"Confirm edits":"Read-only";
        TextView metadata=label((endpoint.local?"Phone Linux":"Remote Linux")+"  ·  "+permissions,11,GREEN);
        metadata.setMaxLines(1);metadata.setEllipsize(TextUtils.TruncateAt.END);title.addView(metadata);workBar.addView(title,grow());
        Button more=iconButton("⋮","Workspace details",v->{
            AlertDialog.Builder details=new AlertDialog.Builder(this).setTitle("Workspace details")
                .setMessage("Engine: "+engineVersion+" · "+endpoint.origin+"\nAndroid app: "+appVersion()+"\n"+(path.isEmpty()?"":("Folder: "+path+"\n"))+"Access: "+permissions
                 +"\n\nLeaving this screen does not stop running tasks. Stop them within Work when needed.")
                .setPositiveButton("Refresh",(d,w)->{showWorkspaces("");openProject(item);}).setNegativeButton("Close",null);
            if(EmbeddedLinux.LOCAL_ID.equals(item.optString("id"))&&endpoint.local&&role.equals("admin"))details.setNeutralButton("Add model connection",(d,w)->showConnectionForm(item,endpoint,token));
            else details.setNeutralButton("Check updates",(d,w)->checkUpdates(true));
            details.show();
        });
        more.setContentDescription("Workspace details");workBar.addView(more,new LinearLayout.LayoutParams(dp(48),dp(44)));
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
                if(req.isForMainFrame()&&req.hasGesture()&&target.startsWith("accordcode:")) showLinuxHelp();
                return true;
            }
            @Override public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest req) {
                if(endpoint.contains(req.getUrl().toString())) return null;
                return new WebResourceResponse("text/plain","UTF-8",403,"Blocked origin",java.util.Collections.emptyMap(),new ByteArrayInputStream(new byte[0]));
            }
            @Override public void onPageFinished(WebView v,String url) {
                if(endpoint.contains(url)&&browser==v) {
                    // Touch sizes + compact work surface; all actual Work state and actions remain in shared frontend.
                    v.evaluateJavascript("(function(){if(document.getElementById('accord-android-style'))return;const s=document.createElement('style');s.id='accord-android-style';s.textContent=" +
                        JSONObject.quote("@media(max-width:760px){.app-shell{font-size:14px}.main{grid-template-rows:44px minmax(0,1fr)}.topbar{gap:5px;padding-inline:6px}.topbar button,.rail button,.sidebar #new-chat,.sidebar .session-item{min-height:44px}.composer-actions button{min-width:44px;min-height:44px}.compose-area,.active-chat .compose-area{width:calc(100% - 16px);margin-bottom:8px}.app-shell:not(.active-chat) .compose-area{margin-bottom:12px}.app-shell .messages{padding:12px 12px 8px}.app-shell.has-prompt-nav .messages{padding-inline-end:36px}.message,.agents{margin-bottom:16px}.app-shell .permission-actions button{min-height:44px}.sidebar{width:min(86vw,288px);padding:6px}.prompt-nav{width:24px}.app-shell .prompt-tick{min-height:24px}.app-shell:not(.active-chat):not(.reviewing) .task-intro .work-mascot{width:56px;height:42px;max-height:46px}.app-shell:not(.active-chat):not(.reviewing) .intro-body h1{font-size:18px}.council-run .council-grid{gap:5px}.native,.native.controls{display:none!important}}")+
                        ";document.head.append(s);})()",null);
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
        boolean daily=prefs.getBoolean("daily_update_check",true);
        new AlertDialog.Builder(this).setTitle("AccordCode Android "+appVersion())
            .setItems(new String[]{"Check updates", daily?"Daily update check: on":"Daily update check: off", "Linux setup"},
                (d,i)->{if(i==0)checkUpdates(true);else if(i==1){prefs.edit().putBoolean("daily_update_check",!daily).apply();showAppMenu();}else showLinuxHelp();})
            .setNegativeButton("Close",null).show();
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
        Button notificationSettings=button("Enable status & Stop in notifications",false,v->openNotificationSettings());box.addView(notificationSettings,fill(44));spacer(box,6);
        Button fallback=button("Manual Termux setup (optional)",false,v->{linuxDialog.dismiss();showManualLinuxHelp();});box.addView(fallback,fill(44));
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle("This phone").setView(box).setNegativeButton("Close",null).create();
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
            if(screenForeground&&vm.setupActive())dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            else dialog.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            notificationSettings.setVisibility(notificationsEnabled()?View.GONE:View.VISIBLE);
            if(vm.ready&&!vm.stopping&&autoOpen[0]){connectEmbedded(dialog);return;}
            ui.postDelayed(refresh[0],400);
        };
        dialog.setOnDismissListener(v->{ui.removeCallbacks(refresh[0]);if(linuxDialog==dialog){linuxDialog=null;linuxStatus=null;}});
        dialog.show();refresh[0].run();
    }
    private boolean notificationsEnabled(){
        android.app.NotificationManager nm=getSystemService(android.app.NotificationManager.class);
        if(!nm.areNotificationsEnabled())return false;
        android.app.NotificationChannel channel=nm.getNotificationChannel("accordcode-linux");
        return channel==null||channel.getImportance()!=android.app.NotificationManager.IMPORTANCE_NONE;
    }
    private void openNotificationSettings(){
        if(android.os.Build.VERSION.SDK_INT>=33&&checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=PackageManager.PERMISSION_GRANTED
            &&!prefs.getBoolean("linux_notification_prompted",false)){
            prefs.edit().putBoolean("linux_notification_prompted",true).apply();
            requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS},ENABLE_LINUX_NOTIFICATIONS);
        }else{
            Intent intent=new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_APP_PACKAGE,getPackageName());
            try{startActivity(intent);}catch(Exception ignored){}
        }
    }
    private boolean startAfterNotificationPrompt;
    private void startEmbedded(){
        if(android.os.Build.VERSION.SDK_INT>=33&&checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=PackageManager.PERMISSION_GRANTED
           &&!prefs.getBoolean("linux_notification_prompted",false)){
            new AlertDialog.Builder(this).setTitle("Linux in notifications")
                .setMessage("Show a persistent Linux status and Stop Linux button in the Android notification shade. Linux can still run and be stopped inside AccordCode if you decline.")
                .setNegativeButton("Continue without",(d,w)->{prefs.edit().putBoolean("linux_notification_prompted",true).apply();startEmbeddedService();})
                .setPositiveButton("Allow notifications",(d,w)->{prefs.edit().putBoolean("linux_notification_prompted",true).apply();startAfterNotificationPrompt=true;requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS},ENABLE_LINUX_NOTIFICATIONS);})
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
        try{startForegroundService(new Intent(this,LinuxService.class));}
        catch(Exception e){if(linuxStatus!=null)linuxStatus.setText("Android refused Linux startup. Reopen the app and try again.");}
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
    private final Runnable setupScreenPulse=new Runnable(){@Override public void run(){
        if(isFinishing()||isDestroyed())return;
        if(vm!=null&&vm.setupActive())getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        ui.postDelayed(this,1000);
    }};
    @Override protected void onResume(){
        super.onResume();screenForeground=true;ui.removeCallbacks(setupScreenPulse);ui.post(setupScreenPulse);
    }
    @Override protected void onPause(){
        screenForeground=false;ui.removeCallbacks(setupScreenPulse);getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if(linuxDialog!=null&&linuxDialog.getWindow()!=null)linuxDialog.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        super.onPause();
    }

    @Override public void onBackPressed() {
        if(browser!=null)showWorkspaces("");else super.onBackPressed();
    }
    @Override protected void onDestroy() {
        generation++;ui.removeCallbacksAndMessages(null);destroyBrowser();worker.shutdownNow();updateWorker.shutdownNow();super.onDestroy();
    }
}
