package su.accordcode.work;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.ActivityNotFoundException;
import android.content.SharedPreferences;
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
    private static final int BG = 0xff141619, PANEL = 0xff1d2023, HIGH = 0xff282b2e;
    private static final int TEXT = 0xffe3e3e5, MUTED = 0xffbdc1c6, BLUE = 0xffa8c7fa, ON_BLUE = 0xff062e6f;
    private static final int GREEN = 0xffa8d5b4, RED = 0xffffb4ab;
    private static final int PICK_FILE = 101;
    private SharedPreferences prefs;
    private JSONArray entries = new JSONArray();
    private LinearLayout root;
    private TextView status;
    private WebView browser;
    private Endpoint browserEndpoint;
    private ValueCallback<Uri[]> pendingFile;
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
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
        try { entries = new JSONArray(prefs.getString("entries", "[]")); }
        catch (Exception ignored) { entries = new JSONArray(); }
        showWorkspaces("");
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
        Button b = new Button(this); b.setText(text); b.setAllCaps(false); b.setTextSize(14);
        b.setMinHeight(dp(48)); b.setMinimumHeight(dp(48)); b.setMinWidth(dp(48)); b.setMinimumWidth(dp(48));
        b.setPadding(dp(12), dp(5), dp(12), dp(5)); b.setTextColor(accent ? ON_BLUE : TEXT);
        b.setBackground(buttonBg(accent ? BLUE : HIGH, 10)); b.setOnClickListener(action); return b;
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

    private void showWorkspaces(String message) {
        generation++; busy = false;
        destroyBrowser();
        base();
        LinearLayout bar = row();
        bar.setPadding(dp(18), dp(10), dp(12), dp(10));
        ImageView icon = new ImageView(this); icon.setImageResource(R.drawable.ic_accord);
        bar.addView(icon, new LinearLayout.LayoutParams(dp(36),dp(36)));
        LinearLayout name = column(); name.setPadding(dp(10), 0, 0, 0);
        name.addView(strong("AccordCode", 20, TEXT));
        name.addView(label("WORK  /  MOBILE", 10, MUTED));
        bar.addView(name, grow());
        Button help = button("Linux setup", false, v -> showLinuxHelp());
        bar.addView(help);
        Button menu = button("⋮",false,v->showAppMenu());menu.setContentDescription("AccordCode settings");
        LinearLayout.LayoutParams menuLp=new LinearLayout.LayoutParams(dp(48),dp(48));menuLp.setMarginStart(dp(5));bar.addView(menu,menuLp);
        root.addView(bar, fill(-2));

        ScrollView scroll = new ScrollView(this); scroll.setFillViewport(false);
        LinearLayout body = column(); body.setPadding(dp(18),dp(16),dp(18),dp(22)); scroll.addView(body, fill(-2));
        LinearLayout heading = row(); heading.addView(strong("Workspaces", 23, TEXT), grow());
        Button add = button("+  Add", true, v -> addProject(null, false)); heading.addView(add);
        body.addView(heading); spacer(body,8);
        body.addView(label("Open a project running in Linux. Sessions, files, and model connections remain on that engine.", 14, MUTED));
        spacer(body,12);
        status = label(message, 13, message.isEmpty() ? MUTED : RED);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setVisibility(message.isEmpty()?View.GONE:View.VISIBLE);
        body.addView(status, fill(-2)); spacer(body,10);
        if(availableUpdate!=null) { body.addView(button("Android update · "+availableUpdate.tag,true,v->showUpdateResult(availableUpdate)),fill(48));spacer(body,10); }

        if (entries.length() == 0) {
            LinearLayout empty = column(); pad(empty, 16); empty.setBackground(shape(PANEL,12));
            empty.addView(strong("Run projects on this phone", 17, TEXT)); spacer(empty,5);
            empty.addView(label("Start the optional Linux runtime in Termux. It has its own disk and project folders.", 14, MUTED));
            spacer(empty,12);
            empty.addView(button("Add phone workspace", true, v -> addProject(null, false)), fill(48));
            spacer(empty,8);
            empty.addView(button("Pair with PC or VPS", false, v -> addProject(null, true)), fill(48));
            body.addView(empty, fill(-2));
        } else {
            body.addView(strong("SAVED", 12, MUTED)); spacer(body,7);
            for (int i=0; i<entries.length(); i++) {
                JSONObject item = entries.optJSONObject(i); if (item == null) continue;
                addWorkspaceRow(body, item); spacer(body,8);
            }
            spacer(body,8);
            body.addView(button("Pair another device", false, v -> addProject(null, true)), fill(48));
        }
        spacer(body,22);
        TextView note = label("Work only · no ordinary chat list\nPhone files are not shared automatically. Remote pairing requires administrator approval.", 12, MUTED);
        note.setLineSpacing(dp(3),1); body.addView(note);
        root.addView(scroll, new LinearLayout.LayoutParams(-1,0,1));
    }

    private void addWorkspaceRow(LinearLayout body, JSONObject item) {
        String name = item.optString("name","Workspace");
        String origin = item.optString("origin","");
        LinearLayout card = row(); card.setBackground(buttonBg(PANEL, 12)); pad(card, 12);
        LinearLayout words = column();
        TextView title = strong(name, 17, TEXT);
        title.setMaxLines(1); title.setEllipsize(TextUtils.TruncateAt.END); words.addView(title);
        String where = origin.startsWith("http://127.0.0.1") || origin.startsWith("https://127.0.0.1") ? "This phone" : "Remote Linux";
        String state = item.optString("status", "");
        String description = where + "  ·  " + ("pending".equals(state) ? "Awaiting approval" : origin);
        TextView detail = label(description,12,MUTED); detail.setMaxLines(2); words.addView(detail);
        words.setFocusable(true); words.setClickable(true);
        words.setOnClickListener(v -> openProject(item)); words.setContentDescription("Open " + name);
        card.addView(words, grow());
        Button open = button("Open",false,v -> openProject(item)); card.addView(open);
        Button more = button("⋮",false, v -> workspaceOptions(item)); more.setContentDescription("Manage " + name);
        LinearLayout.LayoutParams moreLp = new LinearLayout.LayoutParams(dp(48),dp(48)); moreLp.setMarginStart(dp(6)); card.addView(more,moreLp);
        body.addView(card, fill(-2));
    }

    private void workspaceOptions(JSONObject item) {
        new AlertDialog.Builder(this).setTitle(item.optString("name","Workspace"))
            .setItems(new String[]{"Edit connection", "Forget workspace"}, (d, which) -> {
                if (which == 0) addProject(item, false);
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

    private void addProject(JSONObject existing, boolean pairFirst) {
        LinearLayout fields = column(); pad(fields,18);
        fields.addView(label("PROJECT LABEL",12,MUTED)); spacer(fields,5);
        EditText name = field("e.g. MineFame", existing==null?"":existing.optString("name"),false);
        fields.addView(name,fill(50)); spacer(fields,15);
        fields.addView(label("ENGINE ADDRESS",12,MUTED)); spacer(fields,5);
        EditText url = field("http://127.0.0.1:8787", existing!=null?existing.optString("origin"):(pairFirst?"":"http://127.0.0.1:8787"),false);
        url.setSingleLine(true); url.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        fields.addView(url,fill(50)); spacer(fields,6);
        fields.addView(label("HTTP is allowed only for 127.0.0.1. Use trusted HTTPS for remote engines.",12,MUTED)); spacer(fields,12);
        Switch pair = new Switch(this); pair.setText("Use one-time device pairing code"); pair.setTextColor(TEXT); pair.setChecked(pairFirst);
        fields.addView(pair,fill(48)); spacer(fields,4);
        EditText secret = field(pairFirst?"Pairing code":"Server token", "",true);
        fields.addView(secret,fill(50)); spacer(fields,8);
        TextView hint = label("",12,MUTED); fields.addView(hint);
        Runnable updateHint = () -> {
            secret.setHint(pair.isChecked()?"Pairing code":"Server token");
            hint.setText(pair.isChecked()
                ? "Create a pairing code on the server. An administrator must approve this phone; file access is a separate consent."
                : "Use the token printed by your own engine. A server admin token gives full API access." + (existing != null ? " Leave blank to keep the saved token if the address does not change." : ""));
        };
        updateHint.run();
        pair.setOnCheckedChangeListener((b,checked)->updateHint.run());
        TextView error = label("",13,RED); error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE); spacer(fields,8); fields.addView(error);
        ScrollView wrapper = new ScrollView(this); wrapper.addView(fields);
        AlertDialog dialog = new AlertDialog.Builder(this).setTitle(existing==null?"Connect workspace":"Edit workspace")
            .setView(wrapper).setNegativeButton("Cancel",null).setPositiveButton("Connect", null).create();
        dialog.setOnShowListener(d -> {
            if (dialog.getWindow()!=null) dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                try {
                    String projectName = name.getText().toString().trim();
                    if (projectName.isEmpty() || projectName.length()>96 || projectName.chars().anyMatch(Character::isISOControl))
                        throw new IllegalArgumentException("Enter a project label (1–96 printable characters).");
                    Endpoint endpoint = Endpoint.parse(url.getText().toString());
                    String entered = secret.getText().toString().trim(); String id = existing==null?UUID.randomUUID().toString():existing.getString("id");
                    boolean pairing = pair.isChecked();
                    if (entered.isEmpty() && (existing==null || pairing || !endpoint.origin.equals(existing.optString("origin"))))
                        throw new IllegalArgumentException(pairing?"Enter the one-time pairing code.":"Enter the server token.");
                    if (pairing && entered.length()>256) throw new IllegalArgumentException("Pairing code is too long.");
                    if (!pairing && !entered.isEmpty()) ApiClient.requireToken(entered);
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
                    dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);
                    dialog.setCancelable(false); error.setTextColor(MUTED); error.setText("Connecting…");
                    worker.execute(() -> {
                        String token; JSONObject item = null;
                        try {
                            ApiClient api = new ApiClient(endpoint);
                            api.verifyServer();
                            if (pairing) {
                                JSONObject response = api.post("/devices/pair", null,new JSONObject().put("name", "AccordCode Android · "+projectName).put("code",entered));
                                token = response.getString("token"); ApiClient.requireToken(token);
                            } else token = entered.isEmpty()?Vault.decrypt(id,endpoint,existing.getJSONObject("token")):entered;
                            JSONObject me = api.get("/devices/me",token);
                            String state=me.optString("status"), role=me.optString("role");
                            if (!"pending".equals(state)&&!"approved".equals(state)) throw new IOException("Device is not authorized.");
                            item = new JSONObject().put("id",id).put("name",projectName).put("origin",endpoint.origin)
                                .put("status",state).put("role",role).put("device_id",me.optString("device_id"))
                                .put("token",Vault.encrypt(id,endpoint,token));
                            JSONObject saved = item;
                            runOnUiThread(() -> {
                                if (isFinishing() || isDestroyed()) return;
                                secret.setText("");
                                if (!save(saved)) { error.setTextColor(RED);error.setText("Cannot save workspace.");enable(dialog);return;}
                                dialog.dismiss(); showWorkspaces("");
                                if ("pending".equals(state)) showPending(saved);
                                else openProject(saved);
                            });
                        } catch (Exception ex) {
                            String explanation = explain(ex, endpoint);
                            runOnUiThread(()->{if (isFinishing()||isDestroyed())return; error.setTextColor(RED); error.setText(explanation); enable(dialog);});
                        }
                    });
                } catch (Exception ex) { error.setTextColor(RED); error.setText(ex.getMessage()); }
            });
        }); dialog.show();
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
            return endpoint.local ? "Phone Linux engine is not reachable. Start it in Termux and check the port."
                                  : "Remote engine is unreachable. Check the HTTPS address and connection.";
        }
        if (error instanceof IOException || error instanceof IllegalArgumentException) {
            String text = error.getMessage();
            // Only return our known static messages, never a network/library exception which may mention credentials.
            if (text != null && (text.startsWith("Server returned HTTP ") || text.startsWith("Authorization rejected.")
                || text.equals("This endpoint is not a compatible AccordCode server.")
                || text.equals("Server response is too large.") || text.equals("Device is not authorized.")
                || text.equals("Missing or invalid server token.") || text.equals("Server token must be printable ASCII without spaces."))) return text;
        }
        return "Connection or saved credential failed. Check the engine, then edit or reconnect the workspace.";
    }

    private void setStatus(String value, int color) {
        if (status != null) { status.setVisibility(value.isEmpty()?View.GONE:View.VISIBLE);status.setTextColor(color);status.setText(value); }
    }
    private void openProject(JSONObject item) {
        if (busy) return;
        busy = true; final int request = ++generation;
        setStatus("Opening " + item.optString("name", "workspace") + "…", MUTED);
        worker.execute(() -> {
            Endpoint endpoint;
            try { endpoint=Endpoint.parse(item.getString("origin")); }
            catch(Exception e) { runOnUiThread(()->{if(request==generation){busy=false;setStatus("Saved address is invalid.",RED);}});return; }
            try {
                String token=Vault.decrypt(item.getString("id"),endpoint,item.getJSONObject("token"));
                ApiClient api=new ApiClient(endpoint);
                String engineVersion=api.verifyServer().optString("version","unknown");
                JSONObject me=api.get("/devices/me",token);
                String state=me.optString("status"),role=me.optString("role");
                if (!state.equals("pending")&&!state.equals("approved")) throw new IOException("Device is not authorized.");
                String workspace="", sandbox="";
                if (role.equals("admin")&&state.equals("approved")) {
                    JSONObject workspaceInfo=api.get("/desktop/workspace",token);
                    workspace=workspaceInfo.optString("workspace","");sandbox=workspaceInfo.optString("sandbox","");
                }
                String actualWorkspace=workspace, actualSandbox=sandbox;
                runOnUiThread(()->{
                    if (request!=generation || isFinishing() || isDestroyed())return;
                    busy=false;
                    try { item.put("status",state).put("role",role).put("device_id",me.optString("device_id")); save(item); }catch(Exception ignored){}
                    if (state.equals("pending")) { showWorkspaces("");showPending(item); }
                    else showWork(item,endpoint,token,actualWorkspace,role,me.optBoolean("file_access"),actualSandbox,engineVersion);
                });
            } catch(Exception ex) {
                runOnUiThread(()->{if(request==generation&&!isFinishing()&&!isDestroyed()){busy=false;setStatus(explain(ex,endpoint),RED);}});
            }
        });
    }
    private void showPending(JSONObject item) {
        String id=item.optString("device_id");
        new AlertDialog.Builder(this).setTitle("Waiting for device approval")
            .setMessage("The device is registered, but cannot access tasks yet. Approve it on your own server, indicating whether it may modify files.\n\nDevice: "+id)
            .setPositiveButton("Check again",(d,w)->openProject(item)).setNegativeButton("Later",null).show();
    }

    private void showWork(JSONObject item, Endpoint endpoint, String token, String path, String role, boolean files, String sandbox, String engineVersion) {
        destroyBrowser(); base();
        LinearLayout workBar=row(); workBar.setBackgroundColor(PANEL);workBar.setPadding(dp(6),0,dp(6),0);
        Button back=button("‹",false,v->showWorkspaces("")); back.setContentDescription("Workspaces");
        workBar.addView(back,new LinearLayout.LayoutParams(dp(48),dp(44)));
        LinearLayout title=column(); title.setPadding(dp(10),0,dp(4),0);
        TextView name=strong(item.optString("name"),15,TEXT);name.setMaxLines(1);name.setEllipsize(TextUtils.TruncateAt.END);title.addView(name);
        String permissions=sandbox.equals("read-only")?"Read-only":role.equals("admin")?"Admin":files?"Confirm edits":"Read-only";
        TextView metadata=label((endpoint.local?"Phone Linux":"Remote Linux")+"  ·  "+permissions,11,GREEN);
        metadata.setMaxLines(1);metadata.setEllipsize(TextUtils.TruncateAt.END);title.addView(metadata);workBar.addView(title,grow());
        Button more=button("⋮",false,v->new AlertDialog.Builder(this).setTitle("Workspace details")
            .setMessage("Engine: "+engineVersion+" · "+endpoint.origin+"\nAndroid app: "+appVersion()+"\n"+(path.isEmpty()?"":("Folder: "+path+"\n"))+"Access: "+permissions
              +"\n\nLeaving this screen does not stop running tasks. Stop them within Work when needed.")
            .setNeutralButton("Check updates",(d,w)->checkUpdates(true)).setPositiveButton("Refresh",(d,w)->{showWorkspaces("");openProject(item);}).setNegativeButton("Close",null).show());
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
                        JSONObject.quote("@media(max-width:760px){.topbar button,.rail button,.sidebar #new-chat,.sidebar .session-item{min-height:44px}.composer-actions button{min-width:44px;min-height:44px}.compose-area,.active-chat .compose-area{width:calc(100% - 16px)}.messages{padding-top:12px}.app-shell .permission-actions button{min-height:44px}.sidebar{width:min(90vw,300px)}.prompt-nav{width:26px}.app-shell .prompt-tick{min-height:30px}.task-intro .work-mascot{max-height:64px}.intro-body h1{font-size:24px}.council-run .council-grid{gap:6px}.native,.native.controls{display:none!important}}")+
                        ";document.head.append(s);})()",null);
                }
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
        AlertDialog.Builder dialog=new AlertDialog.Builder(this).setTitle(newer?"Android update available":"Android update check")
            .setMessage(message).setNegativeButton("Close",null);
        if(release!=null)dialog.setPositiveButton("Open official release",(d,w)->{
            // The release page and exact asset URL were verified against the official repository.
            try{startActivity(new Intent(Intent.ACTION_VIEW,Uri.parse(release.page)));}
            catch(ActivityNotFoundException e){Toast.makeText(this,"No browser available.",Toast.LENGTH_LONG).show();}
        });
        dialog.show();
    }

    private void showLinuxHelp() {
        LinearLayout help=column(); pad(help,18);
        help.addView(strong("This phone",16,TEXT));spacer(help,6);
        help.addView(label("The optional AccordCode Linux VM (mobile-linux/README.md) runs separately in Termux without Android root. It has a private virtual disk; no phone folders are mounted. Follow the build/install steps there, then run python vm.py serve and enter the printed loopback token in Add. Only connect to a server you started and trust.",14,MUTED));
        spacer(help,10);
        TextView commands=label("cd accordcode/mobile-linux\npython vm.py init\npython vm.py start\npython vm.py build-engine\npython vm.py serve",12,TEXT);commands.setTypeface(Typeface.MONOSPACE);commands.setTextIsSelectable(true);commands.setPadding(dp(10),dp(10),dp(10),dp(10));commands.setBackground(shape(HIGH,8));help.addView(commands,fill(-2));spacer(help,14);
        help.addView(button("Open Termux",false,v->{
            Intent launch=getPackageManager().getLaunchIntentForPackage("com.termux");
            if(launch==null){Toast.makeText(this,"Install Termux from its official distribution first.",Toast.LENGTH_LONG).show();return;}
            startActivity(launch);
        }),fill(48));
        spacer(help,18);help.addView(strong("PC / VPS",16,TEXT));spacer(help,6);
        help.addView(label("Run accordcode serve for an explicit project on a trusted Linux machine. Access it over a trusted authenticated HTTPS transport (not public plain HTTP). Create a device pairing code on the engine, then approve this phone. Provider keys stay in Linux; this app only stores its server token in Android Keystore.",14,MUTED));
        spacer(help,14);
        help.addView(label("No Android all-files access or automatic provider login. Commands run on the connected engine and its existing permission and sandbox policies remain in effect.",12,MUTED));
        ScrollView wrapper=new ScrollView(this);wrapper.addView(help);
        new AlertDialog.Builder(this).setTitle("Linux runtime").setView(wrapper).setPositiveButton("Done",null).show();
    }

    @Override public void onBackPressed() {
        if(browser!=null)showWorkspaces("");else super.onBackPressed();
    }
    @Override protected void onDestroy() {
        generation++;destroyBrowser();worker.shutdownNow();updateWorker.shutdownNow();super.onDestroy();
    }
}
