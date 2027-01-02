package su.accordcode.work;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.InputType;
import android.text.TextUtils;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** One native Android conversation history. A selected workspace is only an execution target. */
final class PhoneChatUi {
    static final int PICK_TEXT=718;
    interface Host {
        void displayPhonePage(View page);
        void openLinux();
        void openSettings();
        List<Location> locations();
        void checkLocation(String id,boolean offerTrust,Runnable complete);
    }
    static final class Location {
        final String id,label,status,origin;final boolean available;
        final java.util.concurrent.Callable<WorkspaceExecutionClient> connect;
        Location(String id,String label,String status,boolean available,java.util.concurrent.Callable<WorkspaceExecutionClient> connect){
            this(id,label,status,available,"",connect);
        }
        Location(String id,String label,String status,boolean available,String origin,java.util.concurrent.Callable<WorkspaceExecutionClient> connect){
            this.id=id;this.label=label;this.status=status;this.available=available;this.origin=origin;this.connect=connect;
        }
    }
    private final Activity activity;
    private final Host host;
    private final int bg,panel,high,fg,muted,blue,onBlue,red,divider;
    private final Handler ui=new Handler(Looper.getMainLooper());
    private final ExecutorService data=Executors.newSingleThreadExecutor();
    private final ExecutorService network=Executors.newSingleThreadExecutor();
    private final PhoneChatVoice voice;
    private PhoneChatStore store;
    private List<PhoneChatStore.Profile> profiles=new ArrayList<>();
    private List<PhoneChatStore.Chat> chats=new ArrayList<>();
    private PhoneChatStore.Chat selected;
    private PhoneChatClient.Cancellation cancellation;
    private String runningId, runningText="", streamed="", notice="", storageError="";
    private String screen="home", returnScreen="home", attachmentChat;
    private boolean visible, loading=true, operation, streamPaintQueued;
    private volatile boolean destroyed;
    private int navigationEpoch;
    private TextView locationLabel, locationStatus, streamText, banner, modelLabel;
    private LinearLayout toolCards;
    private final java.util.LinkedHashMap<String,PhoneChatStore.ToolActivity> liveTools=new java.util.LinkedHashMap<>();
    private final java.util.List<PhoneChatRepository.Usage> liveUsage=new java.util.ArrayList<>();
    private TextView liveUsageView;
    private AndroidProviderAuthHost.Attempt accountAttempt;
    private AlertDialog accountProgress;
    private int accountAttemptEpoch;
    private boolean foreground=true;
    private String previousLocationStatus="",previousLocationId="";
    private AlertDialog approvalDialog;
    private java.util.concurrent.CountDownLatch approvalLatch;
    private Button send, mic, plus;
    private EditText composer;
    private ScrollView transcript;
    private LinearLayout messages, page;
    private String draftChat, draftText="", requestedChatId;
    private Runnable saveLater;
    private final Runnable guestPulse=new Runnable(){@Override public void run(){
        if(destroyed||!visible)return;
        refreshLocation();
        ui.postDelayed(this,800);
    }};

    PhoneChatUi(Activity a,Host h,int bg,int panel,int high,int fg,int muted,int blue,int onBlue,int red,int divider){
        activity=a;host=h;this.bg=bg;this.panel=panel;this.high=high;this.fg=fg;this.muted=muted;this.blue=blue;
        this.onBlue=onBlue;this.red=red;this.divider=divider;voice=new PhoneChatVoice(a);
        data.execute(()->{
            try{PhoneChatStore value=PhoneChatStore.get(activity.getApplicationContext());
                List<PhoneChatStore.Profile> p=value.profiles();List<PhoneChatStore.Chat> c=value.chats();
                ui.post(()->{if(destroyed)return;store=value;profiles=p;chats=c;loading=false;if(visible){render();if(requestedChatId!=null){String id=requestedChatId;requestedChatId=null;loadChat(id);}}});
            }catch(Exception e){ui.post(()->{if(destroyed)return;loading=false;storageError="Chat storage could not be opened. Existing data was not reset.";if(visible)render();});}
        });
    }
    boolean nested(){return visible&&!"home".equals(screen);}
    String selectedId(){return "chat".equals(screen)&&selected!=null?selected.id:null;}
    boolean isLocationSelected(String id){return visible&&"chat".equals(screen)&&selected!=null&&id.equals(selected.workspaceId)&&runningId==null;}
    void showHome(){cancelAccountAttempt();navigationEpoch++;requestedChatId=null;leaveEditor();draftChat=null;draftText="";screen="home";selected=null;notice="";visible=true;render();reload();startPulse();}
    void restoreChat(String id){showHome();if(id==null)return;if(store==null){requestedChatId=id;return;}loadChat(id);}
    void hide(){cancelAccountAttempt();navigationEpoch++;rejectApproval();leaveEditor();visible=false;ui.removeCallbacks(guestPulse);}
    void resume(){if(destroyed||visible)return;visible=true;render();reload();startPulse();}
    void pause(){foreground=false;rejectApproval();voice.cancel();flushDraft();}
    void foreground(){foreground=true;}
    private void rejectApproval(){if(approvalDialog!=null){approvalDialog.dismiss();approvalDialog=null;}if(approvalLatch!=null){approvalLatch.countDown();approvalLatch=null;}}
    void close(){cancelAccountAttempt();pause();destroyed=true;visible=false;ui.removeCallbacksAndMessages(null);if(cancellation!=null)cancellation.cancel();network.shutdownNow();data.shutdown();}
    boolean back(){
        if(!visible)return false;
        if("profiles".equals(screen)){cancelAccountAttempt();flushDraft();screen=returnScreen;if("chat".equals(screen)&&selected!=null){open(selected,draftText);}else showHome();return true;}
        if("chat".equals(screen)){rejectApproval();showHome();return true;}
        return false;
    }
    void showProfiles(){
        navigationEpoch++;
        if(!visible){returnScreen="home";visible=true;}else returnScreen=screen;
        leaveEditor();screen="profiles";notice="";render();reload();
    }
    private void startPulse(){ui.removeCallbacks(guestPulse);ui.post(guestPulse);}
    private void reload(){
        if(store==null||destroyed)return;
        data.execute(()->{try{List<PhoneChatStore.Profile> p=store.profiles();List<PhoneChatStore.Chat> c=store.chats();
            ui.post(()->{if(destroyed)return;profiles=p;chats=c;if(visible&&!"chat".equals(screen))render();});
        }catch(Exception ignored){}});
    }
    private int dp(float n){return Math.round(n*activity.getResources().getDisplayMetrics().density);}
    private LinearLayout column(){LinearLayout l=new LinearLayout(activity);l.setOrientation(LinearLayout.VERTICAL);return l;}
    private LinearLayout row(){LinearLayout l=new LinearLayout(activity);l.setGravity(Gravity.CENTER_VERTICAL);return l;}
    private LinearLayout.LayoutParams fill(int h){return new LinearLayout.LayoutParams(-1,h<0?h:dp(h));}
    private LinearLayout.LayoutParams weight(){return new LinearLayout.LayoutParams(0,-2,1);}
    private TextView text(String value,float size,int color){
        TextView t=new TextView(activity);t.setText(value);t.setTextSize(size);t.setTextColor(color);t.setIncludeFontPadding(false);t.setTypeface(Typeface.DEFAULT,Typeface.NORMAL);return t;
    }
    private GradientDrawable shape(int color,int radius){GradientDrawable d=new GradientDrawable();d.setColor(color);d.setCornerRadius(dp(radius));return d;}
    private Button button(String value,String description,boolean accent,View.OnClickListener action){
        Button b=new Button(activity);b.setText(value);b.setTextSize(14);b.setAllCaps(false);b.setTypeface(Typeface.DEFAULT,Typeface.NORMAL);
        b.setMinHeight(dp(48));b.setMinimumHeight(dp(48));b.setMinWidth(dp(48));b.setMinimumWidth(dp(48));b.setPadding(dp(10),0,dp(10),0);
        b.setTextColor(accent?onBlue:fg);b.setBackground(shape(accent?blue:high,24));b.setElevation(0);b.setStateListAnimator(null);
        b.setContentDescription(description);b.setOnClickListener(action);return b;
    }
    private Button icon(String value,String description,View.OnClickListener action){
        GlyphButton b=new GlyphButton(value,fg);b.setContentDescription(description);b.setOnClickListener(action);
        b.setBackground(shape(Color.TRANSPARENT,24));return b;
    }
    private final class GlyphButton extends Button {
        private final int ink;
        GlyphButton(String glyph,int color){
            super(activity);ink=color;setText(glyph);setTextColor(Color.TRANSPARENT);setPadding(0,0,0,0);setAllCaps(false);
            setMinWidth(dp(48));setMinimumWidth(dp(48));setMinHeight(dp(48));setMinimumHeight(dp(48));setStateListAnimator(null);
        }
        @Override protected void onDraw(android.graphics.Canvas c){
            super.onDraw(c);c.save();float scale=dp(23)/24f;c.translate((getWidth()-24*scale)/2,(getHeight()-24*scale)/2);c.scale(scale,scale);
            android.graphics.Paint p=new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);p.setColor(ink);p.setStyle(android.graphics.Paint.Style.STROKE);p.setStrokeWidth(1.9f);p.setStrokeCap(android.graphics.Paint.Cap.ROUND);p.setStrokeJoin(android.graphics.Paint.Join.ROUND);
            String glyph=getText().toString();
            if(glyph.equals("+")){c.drawLine(5,12,19,12,p);c.drawLine(12,5,12,19,p);}
            else if(glyph.equals("‹")){c.drawLine(16,5,9,12,p);c.drawLine(9,12,16,19,p);}
            else if(glyph.equals("↑")){c.drawLine(12,19,12,5,p);c.drawLine(6,11,12,5,p);c.drawLine(12,5,18,11,p);}
            else if(glyph.equals("■")){p.setStyle(android.graphics.Paint.Style.FILL);c.drawRoundRect(7,7,17,17,1.5f,1.5f,p);}
            else if(glyph.equals("▣")){c.drawRoundRect(8,7,20,20,2,2,p);c.drawLine(4,4,16,4,p);c.drawLine(4,4,4,16,p);}
            else if(glyph.equals("⋮")){p.setStyle(android.graphics.Paint.Style.FILL);for(int y=5;y<=19;y+=7)c.drawCircle(12,y,1.6f,p);}
            else if(glyph.equals("⚙")){c.drawCircle(12,12,3,p);c.drawCircle(12,12,7,p);for(int i=0;i<8;i++){c.save();c.rotate(i*45,12,12);c.drawLine(12,2,12,5,p);c.restore();}}
            else if(glyph.equals("♩")){c.drawRoundRect(9,3,15,14,3,3,p);c.drawArc(6,4,18,18,0,180,false,p);c.drawLine(12,18,12,21,p);c.drawLine(9,21,15,21,p);}
            c.restore();
        }
    }
    /** The four original pixel mascots from the AccordCode shared home artwork. */
    private static final class Mascot extends View {
        Mascot(Context c){super(c);setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);}
        @Override protected void onDraw(android.graphics.Canvas canvas){
            super.onDraw(canvas);canvas.save();float unit=Math.min(getWidth()/130f,getHeight()/90f);canvas.translate((getWidth()-130*unit)/2,0);canvas.scale(unit,unit);
            android.graphics.Paint p=new android.graphics.Paint();p.setAntiAlias(false);
            int[][] colors={{0xff34d399,20,10,30,10,10,20,10,10,30,20,10,10,50,20,10,10,10,30,50,10},
                {0xff38bdf8,70,10,50,10,70,20,10,10,90,20,10,10,110,20,10,10,70,30,50,10},
                {0xffa78bfa,20,50,30,10,10,60,20,10,40,60,20,10,10,70,50,10},
                {0xfffbbf24,70,50,20,10,100,50,20,10,70,60,10,10,90,60,10,10,110,60,10,10,70,70,50,10}};
            for(int[] agent:colors){p.setColor(agent[0]);for(int i=1;i<agent.length;i+=4)canvas.drawRect(agent[i],agent[i+1],agent[i]+agent[i+2],agent[i+1]+agent[i+3],p);}canvas.restore();
        }
    }
    private void addIcon(LinearLayout line,Button b){line.addView(b,new LinearLayout.LayoutParams(dp(48),dp(48)));}
    private void gap(LinearLayout l,int n){l.addView(new View(activity),fill(n));}
    private void section(LinearLayout l,String title){TextView t=text(title,13,muted);t.setPadding(0,dp(14),0,dp(7));l.addView(t,fill(-2));}
    private void divider(LinearLayout l){View line=new View(activity);line.setBackgroundColor(divider);l.addView(line,new LinearLayout.LayoutParams(-1,1));}
    private void present(LinearLayout layout){page=layout;host.displayPhonePage(layout);}
    private LinearLayout bar(String title,String sub,boolean back){
        LinearLayout l=row();l.setPadding(dp(4),0,dp(4),0);
        if(back)addIcon(l,icon("‹","Back",v->back()));else {
            ImageView logo=new ImageView(activity);logo.setImageResource(R.drawable.ic_accord);LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(dp(28),dp(28));lp.leftMargin=dp(10);lp.rightMargin=dp(10);l.addView(logo,lp);
        }
        LinearLayout names=column();TextView name=text(title,18,fg);name.setSingleLine(true);name.setEllipsize(TextUtils.TruncateAt.END);names.addView(name);
        if(!sub.isEmpty()){TextView detail=text(sub,12,muted);detail.setMaxLines(1);detail.setEllipsize(TextUtils.TruncateAt.END);names.addView(detail);}
        l.addView(names,weight());return l;
    }
    private LinearLayout scrolling(LinearLayout parent){
        ScrollView scroll=new ScrollView(activity);scroll.setFillViewport(false);scroll.setVerticalScrollBarEnabled(false);
        LinearLayout inner=column();inner.setPadding(dp(16),dp(8),dp(16),dp(18));scroll.addView(inner,new ScrollView.LayoutParams(-1,-2));
        scroll.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob)->{
            int inset=MobileUiPolicy.contentInset(r-l,dp(760),dp(16));
            if(inner.getPaddingLeft()!=inset)inner.setPadding(inset,dp(8),inset,dp(18));
        });
        parent.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));return inner;
    }
    private LinearLayout listRow(LinearLayout body,String glyph,String title,String desc,View.OnClickListener action){
        LinearLayout line=row();line.setMinimumHeight(dp(56));line.setPadding(0,dp(6),0,dp(6));line.setBackground(new android.graphics.drawable.RippleDrawable(android.content.res.ColorStateList.valueOf(0x24ffffff),shape(Color.TRANSPARENT,10),shape(Color.WHITE,10)));
        TextView symbol=text(glyph,20,muted);symbol.setGravity(Gravity.CENTER);line.addView(symbol,new LinearLayout.LayoutParams(dp(42),dp(42)));
        LinearLayout words=column();TextView name=text(title,15,fg);name.setMaxLines(1);name.setEllipsize(TextUtils.TruncateAt.END);words.addView(name);
        if(!desc.isEmpty()){TextView subtitle=text(desc,12,muted);subtitle.setMaxLines(2);subtitle.setEllipsize(TextUtils.TruncateAt.END);words.addView(subtitle);}
        line.addView(words,weight());TextView chevron=text("›",24,muted);chevron.setPadding(dp(8),0,dp(12),0);line.addView(chevron);
        line.setContentDescription(title+", "+desc);line.setClickable(true);line.setFocusable(true);line.setOnClickListener(action);
        LinearLayout.LayoutParams lp=fill(-2);lp.bottomMargin=dp(4);body.addView(line,lp);return line;
    }
    private PhoneChatStore.Profile profile(String id){for(PhoneChatStore.Profile p:profiles)if(p.id.equals(id))return p;return null;}
    private void render(){
        if(!visible||destroyed)return;
        locationLabel=null;locationStatus=null;streamText=null;toolCards=null;liveUsageView=null;banner=null;composer=null;send=null;mic=null;plus=null;
        if("profiles".equals(screen)){renderProfiles();return;}
        if("chat".equals(screen)&&selected!=null){renderChat();return;}
        renderHome();
    }
    private void renderHome(){
        LinearLayout layout=column();layout.setBackgroundColor(bg);
        LinearLayout top=bar("AccordCode","",false);addIcon(top,icon("+","New chat",v->chooseProfile()));addIcon(top,icon("⚙","Settings",v->host.openSettings()));layout.addView(top,fill(56));
        LinearLayout body=scrolling(layout);
        section(body,"Chats");
        if(loading)body.addView(text("Opening local chat history…",14,muted),fill(-2));
        else if(!storageError.isEmpty())body.addView(text(storageError,14,red),fill(-2));
        else if(profiles.isEmpty()){
            TextView empty=text("Configure a provider to start a conversation.",15,fg);body.addView(empty,fill(-2));gap(body,8);
            body.addView(button("Add provider","Add provider",true,v->{showProfiles();providerMenu();}),fill(48));
        }else if(chats.isEmpty())body.addView(button("Start a conversation","Start conversation",true,v->chooseProfile()),fill(48));
        for(PhoneChatStore.Chat chat:chats){
            PhoneChatStore.Profile p=profile(chat.profileId);
            listRow(body,"▤",chat.title==null||chat.title.isEmpty()?"New chat":chat.title,p==null?"Provider removed":p.name+" · "+chat.model+(chat.id.equals(runningId)?" · Generating…":""),v->loadChat(chat.id));
        }
        if(!notice.isEmpty()){gap(body,8);body.addView(text(notice,13,red),fill(-2));}
        present(layout);startPulse();
    }
    private void chooseProfile(){
        if(store==null){toast("Chat history is still opening.");return;}
        if(operation)return;if(profiles.isEmpty()){showProfiles();return;}
        if(profiles.size()==1){createChat(profiles.get(0).id);return;}
        String[] names=new String[profiles.size()+1];for(int i=0;i<profiles.size();i++){PhoneChatStore.Profile p=profiles.get(i);names[i]=providerChoice(p);}names[names.length-1]="Manage providers";
        new AlertDialog.Builder(activity).setTitle("New chat").setItems(names,(d,i)->{if(i==names.length-1)showProfiles();else createChat(profiles.get(i).id);}).setNegativeButton("Cancel",null).show();
    }
    private void chooseModel(){
        if(selected==null||!PhoneChatUiPolicy.canChangeExecution(runningId,operation)){toast("Stop the current request before changing models.");return;}
        if(profiles.isEmpty()){showProfiles();return;}
        String[] labels=new String[profiles.size()];for(int i=0;i<profiles.size();i++)labels[i]=providerChoice(profiles.get(i));
        new AlertDialog.Builder(activity).setTitle("Model provider").setItems(labels,(d,i)->discoverModels(profiles.get(i))).setNegativeButton("Cancel",null).show();
    }
    private void discoverModels(PhoneChatStore.Profile provider){
        if(selected==null)return;final String chat=selected.id;final int epoch=navigationEpoch;
        final PhoneChatClient.Cancellation cancel=new PhoneChatClient.Cancellation();
        AlertDialog loadingDialog=new AlertDialog.Builder(activity).setTitle("Discover models").setMessage("Requesting the provider's model catalog…").setNegativeButton("Cancel",(d,w)->cancel.cancel()).create();
        loadingDialog.setOnCancelListener(d->cancel.cancel());loadingDialog.show();
        network.execute(()->{List<String> ids=new ArrayList<>();try{ids=PhoneChatClient.discoverModels(store,provider.id,cancel);}catch(Exception ignored){}
            final List<String> choices=ids;ui.post(()->{if(!loadingDialog.isShowing()||cancel.isCancelled()||destroyed||!PhoneChatUiPolicy.acceptsNavigation(visible,navigationEpoch,epoch))return;loadingDialog.dismiss();
                String[] options=new String[choices.size()+1];for(int i=0;i<choices.size();i++)options[i]=choices.get(i);options[choices.size()]="Enter exact model ID";
                new AlertDialog.Builder(activity).setTitle(choices.isEmpty()?"Catalog unavailable · enter model":"Choose model").setItems(options,(dialog,i)->{
                    if(i==choices.size()){EditText field=input("Exact model ID",false);field.setText(provider.model);
                        new AlertDialog.Builder(activity).setTitle("Model ID").setView(field).setPositiveButton("Choose",(d,w)->confirmModel(chat,provider,field.getText().toString().trim())).setNegativeButton("Cancel",null).show();}
                    else confirmModel(chat,provider,choices.get(i));
                }).setNegativeButton("Cancel",null).show();
            });
        });
    }
    private void confirmModel(String chat,PhoneChatStore.Profile provider,String model){
        if(model.isEmpty()||selected==null||!chat.equals(selected.id)||runningId!=null||operation)return;
        Runnable apply=()->{operation=true;syncControls();final int epoch=navigationEpoch;flushDraft();data.execute(()->{
            try{PhoneChatStore.Chat changed=store.selectModel(chat,provider.id,model);ui.post(()->{operation=false;
                if(!destroyed&&PhoneChatUiPolicy.acceptsNavigation(visible,navigationEpoch,epoch)&&selected!=null&&chat.equals(selected.id)){selected=changed;render();}reload();
            });}catch(Exception e){ui.post(()->{operation=false;report("Could not change model.");syncControls();});}
        });};
        if(!provider.id.equals(selected.profileId))new AlertDialog.Builder(activity).setTitle("Switch provider for this conversation?")
            .setMessage("Future requests may include existing chat context and will go to "+provider.name+" at "+provider.baseUrl+". The conversation and workspace location stay unchanged.")
            .setNegativeButton("Cancel",null).setPositiveButton("Switch",(d,w)->apply.run()).show();else apply.run();
    }
    private void createChat(String profileId){
        final int epoch=navigationEpoch;operation=true;data.execute(()->{try{PhoneChatStore.Chat c=store.createChat(profileId);ui.post(()->{if(destroyed)return;operation=false;if(PhoneChatUiPolicy.acceptsNavigation(visible,navigationEpoch,epoch)){leaveEditor();open(c,"");}reload();});}
            catch(Exception e){ui.post(()->{operation=false;if(visible)toast("Unable to create chat.");});}});
    }
    private void loadChat(String id){
        if(store==null||operation)return;final int epoch=navigationEpoch;operation=true;data.execute(()->{try{
            PhoneChatStore.Chat c=store.chat(id);String draft=store.draft(id);ui.post(()->{if(destroyed)return;operation=false;if(c!=null&&PhoneChatUiPolicy.acceptsNavigation(visible,navigationEpoch,epoch)){leaveEditor();open(c,draft);}});
        }catch(Exception e){ui.post(()->{operation=false;if(visible)toast("Unable to open chat.");});}});
    }
    private void open(PhoneChatStore.Chat c,String draft){navigationEpoch++;selected=c;screen="chat";notice="";draftChat=c.id;draftText=draft==null?"":draft;render();if(!c.workspaceId.isEmpty())host.checkLocation(c.workspaceId,false,()->refreshLocation());}
    private void renderProfiles(){
        LinearLayout layout=column();layout.setBackgroundColor(bg);LinearLayout top=bar("Model providers","One conversation history",true);
        addIcon(top,icon("+","Add provider",v->providerMenu()));layout.addView(top,fill(56));
        LinearLayout body=scrolling(layout);
        body.addView(text("One provider list for every conversation. API keys stay in Android's encrypted storage; workspace tools never receive them.",14,muted),fill(-2));gap(body,12);
        if(loading)body.addView(text("Opening storage…",14,muted));
        else if(!storageError.isEmpty())body.addView(text(storageError,14,red));
        else{
            for(PhoneChatStore.Profile p:profiles)listRow(body,"◉",p.name,protocolName(p.protocol)+" · "+p.model+("openrouter_oauth".equals(p.authKind)?" · OpenRouter":" · API key"),v->providerActions(p));
            body.addView(button("Add provider","Add provider",true,v->providerMenu()),fill(48));gap(body,10);
            body.addView(text("OpenRouter account sign-in is available. ChatGPT, Claude and Google account sign-in are not supported in this Android build. Use an API key for supported APIs.",12,muted),fill(-2));
        }
        present(layout);
    }
    private EditText input(String hint,boolean secret){
        EditText e=new EditText(activity);e.setTextSize(15);e.setTextColor(fg);e.setHintTextColor(muted);e.setHint(hint);e.setSingleLine(true);
        e.setInputType(InputType.TYPE_CLASS_TEXT|(secret?InputType.TYPE_TEXT_VARIATION_PASSWORD:InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS));
        e.setPadding(dp(12),0,dp(12),0);e.setMinHeight(dp(48));e.setBackground(shape(high,9));
        if(secret){e.setSaveEnabled(false);e.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);e.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);}return e;
    }
    private static final String[] PROTOCOLS={"chat_completions","anthropic_messages","openai_responses"};
    private static final String[] PROTOCOL_NAMES={"OpenAI Chat Completions","Anthropic Messages","OpenAI Responses"};
    private static String protocolName(String value){
        for(int i=0;i<PROTOCOLS.length;i++)if(PROTOCOLS[i].equals(value))return PROTOCOL_NAMES[i];return "Unknown protocol";
    }
    private static String defaultEndpoint(String protocol){return "anthropic_messages".equals(protocol)?"https://api.anthropic.com/v1":"https://api.openai.com/v1";}
    private String providerChoice(PhoneChatStore.Profile profile){
        int count=0;for(PhoneChatStore.Profile p:profiles)if(p.name.equalsIgnoreCase(profile.name))count++;
        String label=profile.name+" · "+protocolName(profile.protocol)+" · "+profile.model;
        if(count>1)label+=" · "+profile.baseUrl+" · local "+profile.id.substring(0,Math.min(8,profile.id.length()));
        return label;
    }
    private boolean uniqueProviderLabel(String label){
        if(label==null||label.trim().isEmpty())return false;
        for(PhoneChatStore.Profile p:profiles)if(label.trim().equalsIgnoreCase(p.name.trim()))return false;
        return true;
    }
    private void providerMenu(){
        if(store==null||operation||accountAttempt!=null)return;
        new AlertDialog.Builder(activity).setTitle("Connect provider").setItems(
            new String[]{"API key · choose protocol","Sign in with OpenRouter"},(d,i)->{if(i==0)providerForm();else openRouterForm();}
        ).setNegativeButton("Cancel",null).show();
    }
    private void providerForm(){
        if(store==null||operation)return;
        LinearLayout form=column();form.setPadding(dp(20),dp(8),dp(20),dp(4));
        EditText name=input("Name",false),base=input("HTTPS API root (including /v1)",false),model=input("Exact model ID",false),key=input("API key",true);base.setText(defaultEndpoint(PROTOCOLS[0]));
        final String[] protocol={PROTOCOLS[0]};final int[] discoveryEpoch={0};final PhoneChatClient.Cancellation[] activeDiscovery={null};
        form.addView(name,fill(48));gap(form,8);
        TextView caption=text("API protocol",12,muted);form.addView(caption,fill(-2));gap(form,4);
        Button choice=button(PROTOCOL_NAMES[0]+"  ⌄","Select API protocol",false,v->{
            int checked=java.util.Arrays.asList(PROTOCOLS).indexOf(protocol[0]);
            new AlertDialog.Builder(activity).setTitle("API protocol").setSingleChoiceItems(PROTOCOL_NAMES,checked,(d,i)->{
                d.dismiss();String previous=protocol[0],current=PROTOCOLS[i];
                if(previous.equals(current))return;
                if(activeDiscovery[0]!=null){activeDiscovery[0].cancel();activeDiscovery[0]=null;}discoveryEpoch[0]++;
                if(base.getText().toString().trim().equals(defaultEndpoint(previous)))base.setText(defaultEndpoint(current));
                protocol[0]=current;((Button)v).setText(PROTOCOL_NAMES[i]+"  ⌄");
            }).setNegativeButton("Cancel",null).show();
        });form.addView(choice,fill(48));gap(form,8);
        for(EditText f:new EditText[]{base,model,key}){form.addView(f,fill(48));gap(form,8);}
        TextView error=text("",13,red);form.addView(error,fill(-2));
        Button discover=button("Discover models","Discover provider models",false,v->{
            if(base.getText().toString().trim().isEmpty()||key.getText().toString().trim().isEmpty()){error.setText("Enter HTTPS URL and API key.");return;}
            final String address=base.getText().toString().trim(),secretValue=key.getText().toString().trim(),requestProtocol=protocol[0];
            final int epoch=++discoveryEpoch[0];if(activeDiscovery[0]!=null)activeDiscovery[0].cancel();
            PhoneChatClient.Cancellation cancellation=new PhoneChatClient.Cancellation();activeDiscovery[0]=cancellation;v.setEnabled(false);choice.setEnabled(false);error.setText("Checking provider…");
            network.execute(()->{try{List<String> ids=PhoneChatClient.discoverModels(address,secretValue,requestProtocol,cancellation);ui.post(()->{
                if(destroyed||!form.isAttachedToWindow()||epoch!=discoveryEpoch[0]||cancellation.isCancelled())return;activeDiscovery[0]=null;v.setEnabled(true);choice.setEnabled(true);
                if(!address.equals(base.getText().toString().trim())||!secretValue.equals(key.getText().toString().trim())||!requestProtocol.equals(protocol[0])){error.setText("Connection changed. Discover again.");return;}
                error.setText("");if(ids.isEmpty()){error.setText("Provider returned no models; enter the exact model ID.");return;}
                new AlertDialog.Builder(activity).setTitle("Choose model").setItems(ids.toArray(new String[0]),(d,i)->model.setText(ids.get(i))).setNegativeButton("Cancel",null).show();
            });}catch(Exception e){ui.post(()->{if(!destroyed&&form.isAttachedToWindow()&&epoch==discoveryEpoch[0]){activeDiscovery[0]=null;v.setEnabled(true);choice.setEnabled(true);error.setText("Model discovery failed. Enter an exact model ID manually.");}});}});
        });form.addView(discover,fill(48));gap(form,8);
        TextView note=text("Select the protocol explicitly; a matching URL alone does not determine protocol support.",12,muted);form.addView(note,fill(-2));
        ScrollView scroll=new ScrollView(activity);scroll.addView(form);
        AlertDialog d=new AlertDialog.Builder(activity).setTitle("API provider").setView(scroll).setNegativeButton("Cancel",null).setPositiveButton("Save",null).create();
        d.setOnShowListener(v->{
            if(d.getWindow()!=null){d.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);d.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);}
            d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(save->{
                String n=name.getText().toString().trim(),u=base.getText().toString().trim(),m=model.getText().toString().trim(),k=key.getText().toString().trim(),selectedProtocol=protocol[0];
                if(n.isEmpty()||u.isEmpty()||m.isEmpty()||k.isEmpty()){error.setText("Enter all four values.");return;}
                if(!uniqueProviderLabel(n)){error.setText("A connection already uses this label. Choose a distinct name.");return;}
                if(activeDiscovery[0]!=null){activeDiscovery[0].cancel();activeDiscovery[0]=null;}discoveryEpoch[0]++;
                operation=true;save.setEnabled(false);discover.setEnabled(false);choice.setEnabled(false);error.setText("Saving locally…");
                data.execute(()->{try{store.createProfile(n,u,m,k,selectedProtocol);ui.post(()->{if(destroyed)return;operation=false;key.setText("");d.dismiss();reload();});}
                    catch(Exception ex){ui.post(()->{operation=false;if(d.isShowing()){error.setText("Could not save. Check HTTPS URL, key, model, protocol and secure storage.");save.setEnabled(true);discover.setEnabled(true);choice.setEnabled(true);}});}});
            });
        });d.setOnDismissListener(v->{discoveryEpoch[0]++;if(activeDiscovery[0]!=null)activeDiscovery[0].cancel();key.setText("");});d.show();
    }
    private void openRouterForm(){
        if(accountAttempt!=null||operation||store==null)return;
        LinearLayout form=column();form.setPadding(dp(20),dp(8),dp(20),dp(12));
        TextView consent=text("OpenRouter will open in your system browser. Choose the intended OpenRouter account and review authorization. It creates an API key charged to that account's OpenRouter credits. The key stays on this phone; no chat or model request is sent during sign-in.",14,fg);form.addView(consent,fill(-2));gap(form,12);
        EditText name=input("Local account label",false),model=input("Exact OpenRouter model ID",false);name.setText("OpenRouter");
        form.addView(name,fill(48));gap(form,8);form.addView(model,fill(48));gap(form,8);
        TextView note=text("Each sign-in creates a separate key and connection. The app does not verify your account identity. To revoke access remotely, use openrouter.ai/keys.",12,muted);form.addView(note,fill(-2));
        TextView error=text("",13,red);form.addView(error,fill(-2));
        AlertDialog consentDialog=new AlertDialog.Builder(activity).setTitle("Sign in with OpenRouter").setView(form).setNegativeButton("Cancel",null).setPositiveButton("Continue in browser",null).create();
        consentDialog.setOnShowListener(v->consentDialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(b->{
            String label=name.getText().toString().trim(),id=model.getText().toString().trim();
            if(label.isEmpty()||id.isEmpty()){error.setText("Enter a local label and exact model ID.");return;}
            if(!uniqueProviderLabel(label)){error.setText("This label already identifies a saved connection. Choose a distinct label for the new OpenRouter key.");return;}
            consentDialog.dismiss();beginOpenRouter(label,id);
        }));consentDialog.show();
    }
    private void beginOpenRouter(String label,String model){
        if(accountAttempt!=null||accountProgress!=null||destroyed||!visible)return;
        final int epoch=++accountAttemptEpoch;
        AlertDialog wait=new AlertDialog.Builder(activity).setTitle("Waiting for OpenRouter")
            .setMessage("Complete authorization in your browser. You can cancel at any time.").setNegativeButton("Cancel",(d,w)->cancelAccountFromUi()).create();
        accountProgress=wait;wait.setOnCancelListener(d->cancelAccountFromUi());wait.setOnDismissListener(d->{if(accountProgress==wait)cancelAccountAttempt();});wait.show();
        try{
            AndroidProviderAuthHost.Attempt started=AndroidProviderAuthHost.begin(activity,label,model,new AndroidProviderAuthHost.Callback(){
                @Override public void onComplete(PhoneChatRepository.Profile profile){if(!PhoneChatUiPolicy.acceptsAuthCallback(destroyed,accountAttemptEpoch,epoch))return;finishAccountAttempt();if(visible){reload();toast("OpenRouter connection saved on this phone.");}}
                @Override public void onError(String message){if(!PhoneChatUiPolicy.acceptsAuthCallback(destroyed,accountAttemptEpoch,epoch))return;finishAccountAttempt();if(visible)toast(message==null||message.isEmpty()?"OpenRouter authorization did not complete.":message);}
            });
            if(epoch==accountAttemptEpoch&&accountProgress==wait)accountAttempt=started;else if(started!=null)started.cancel();
        }catch(Exception|LinkageError failure){finishAccountAttempt();toast("Could not open OpenRouter authorization.");}
    }
    private void finishAccountAttempt(){
        accountAttemptEpoch++;accountAttempt=null;AlertDialog old=accountProgress;accountProgress=null;if(old!=null)old.dismiss();
    }
    private void cancelAccountFromUi(){
        cancelAccountAttempt();reload();toast("Authorization cancelled. If OpenRouter created a key, revoke it at openrouter.ai/keys.");
    }
    private void cancelAccountAttempt(){
        accountAttemptEpoch++;AndroidProviderAuthHost.Attempt attempt=accountAttempt;accountAttempt=null;AlertDialog old=accountProgress;accountProgress=null;
        if(attempt!=null)attempt.cancel();if(old!=null)old.dismiss();
    }
    private void providerActions(PhoneChatStore.Profile p){
        boolean account="openrouter_oauth".equals(p.authKind);
        String description=protocolName(p.protocol)+"\n"+p.model+"\n"+p.baseUrl+(account?"\nOpenRouter authorization · local label only":"\nSaved API key");
        new AlertDialog.Builder(activity).setTitle(p.name).setMessage(description)
            .setNegativeButton("Close",null).setNeutralButton("New chat",(d,w)->createChat(p.id))
            .setPositiveButton(account?"Disconnect":"Remove",(d,w)->confirmRemoveProvider(p,account)).show();
    }
    private void confirmRemoveProvider(PhoneChatStore.Profile p,boolean account){
        AlertDialog.Builder confirmation=new AlertDialog.Builder(activity).setTitle(account?"Disconnect OpenRouter?":"Remove provider?")
            .setMessage(account?"Remove this phone's saved API key. Existing chat history remains readable. This does not revoke the key or sign out of OpenRouter in your browser. To revoke access remotely, open the key dashboard.":"Remove the local connection and API key. Existing chat history remains readable. This does not revoke the key at its provider; revoke it in the provider's account settings.")
            .setNegativeButton("Cancel",null).setPositiveButton(account?"Disconnect locally":"Remove locally",(a,b)->data.execute(()->{try{store.removeProfile(p.id);ui.post(()->reload());}catch(Exception e){ui.post(()->toast("Could not remove provider. Stop any active request first."));}}));
        if(account)confirmation.setNeutralButton("Open key dashboard",(a,b)->{try{
            activity.startActivity(new Intent(Intent.ACTION_VIEW,Uri.parse("https://openrouter.ai/keys")).addCategory(Intent.CATEGORY_BROWSABLE));
        }catch(Exception e){toast("Could not open browser. Visit openrouter.ai/keys.");}});
        confirmation.show();
    }
    private void renderChat(){
        LinearLayout layout=column();layout.setBackgroundColor(bg);PhoneChatStore.Chat current=selected;PhoneChatStore.Profile p=profile(current.profileId);
        LinearLayout top=bar(current.title==null||current.title.isEmpty()?"New chat":current.title,"",true);
        addIcon(top,icon("⋮","Chat options",v->chatOptions()));layout.addView(top,fill(56));
        transcript=new ScrollView(activity);transcript.setFillViewport(true);transcript.setVerticalScrollBarEnabled(false);
        messages=column();messages.setPadding(dp(14),dp(8),dp(14),dp(16));transcript.addView(messages,new ScrollView.LayoutParams(-1,-2));layout.addView(transcript,new LinearLayout.LayoutParams(-1,0,1));
        final LinearLayout messageColumn=messages;transcript.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob)->{
            int inset=MobileUiPolicy.contentInset(r-l,dp(760),dp(14));
            if(messageColumn.getPaddingLeft()!=inset)messageColumn.setPadding(inset,dp(8),inset,dp(16));
        });
        if(current.messages.isEmpty()&&!current.id.equals(runningId)){
            gap(messages,24);messages.addView(new Mascot(activity),fill(68));
            TextView empty=text("What are we working on?",20,fg);empty.setGravity(Gravity.CENTER);messages.addView(empty,fill(-2));
        }
        boolean running=current.id.equals(runningId);
        boolean savedPending=running&&!current.messages.isEmpty()&&"assistant".equals(current.messages.get(current.messages.size()-1).role)&&"pending".equals(current.messages.get(current.messages.size()-1).status);
        for(int i=0;i<current.messages.size();i++){PhoneChatStore.Message m=current.messages.get(i);if(savedPending&&i==current.messages.size()-1)break;
            if(m.tools!=null)for(PhoneChatStore.ToolActivity tool:m.tools)addToolCard(messages,tool);
            message(m.role,m.text,m.status);
            if(m.usage!=null&&!m.usage.isEmpty())addUsage(messages,m.usage);
        }
        if(running){if(!savedPending)message("user",runningText,"complete");toolCards=column();messages.addView(toolCards,fill(-2));for(PhoneChatStore.ToolActivity item:liveTools.values())addToolCard(toolCards,item);streamText=message("assistant",streamed,"pending");String liveReported=usageText(liveUsage);liveUsageView=text(liveReported,12,muted);liveUsageView.setVisibility(liveReported.isEmpty()?View.GONE:View.VISIBLE);liveUsageView.setPadding(dp(12),0,dp(12),dp(8));messages.addView(liveUsageView,fill(-2));}
        LinearLayout bottom=column();bottom.setBackground(shape(panel,20));bottom.setPadding(dp(8),dp(6),dp(8),dp(6));
        banner=text(notice,12,red);banner.setVisibility(notice.isEmpty()?View.GONE:View.VISIBLE);banner.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);bottom.addView(banner,fill(-2));
        LinearLayout locationRow=row();locationRow.setMinimumHeight(dp(48));locationRow.setPadding(dp(9),0,dp(9),0);
        LinearLayout locationWords=column();locationLabel=text("",13,fg);locationLabel.setSingleLine(true);locationLabel.setEllipsize(TextUtils.TruncateAt.END);locationWords.addView(locationLabel);
        locationStatus=text("",11,muted);locationStatus.setMaxLines(2);locationWords.addView(locationStatus);locationRow.addView(locationWords,weight());TextView chevron=text("⌄",18,muted);locationRow.addView(chevron);
        locationRow.setClickable(true);locationRow.setFocusable(true);locationRow.setContentDescription("Select execution location");locationRow.setOnClickListener(v->chooseLocation());bottom.addView(locationRow,fill(-2));
        composer=new EditText(activity);composer.setTextColor(fg);composer.setHintTextColor(muted);composer.setTextSize(16);composer.setHint("Ask anything");
        composer.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_MULTI_LINE|InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);composer.setGravity(Gravity.TOP|Gravity.START);
        composer.setFilters(new android.text.InputFilter[]{(source,start,end,dest,dstart,dend)->{
            String combined=dest.subSequence(0,dstart).toString()+source.subSequence(start,end)+dest.subSequence(dend,dest.length());
            if(PhoneChatUiPolicy.fits(combined,PhoneChatRepository.MAX_USER_BYTES))return null;
            return dest.subSequence(dstart,dend);
        }});
        composer.setBackgroundColor(Color.TRANSPARENT);composer.setPadding(dp(9),dp(9),dp(9),dp(8));composer.setMinHeight(dp(54));composer.setMaxLines(5);
        composer.setText(draftText);composer.setSelection(composer.length());bottom.addView(composer,fill(-2));
        composer.addTextChangedListener(new TextWatcher(){public void beforeTextChanged(CharSequence s,int start,int count,int after){}public void onTextChanged(CharSequence s,int start,int before,int count){draftChat=current.id;draftText=s.toString();scheduleDraft();syncControls();}public void afterTextChanged(Editable e){}});
        LinearLayout actions=row();plus=icon("+","Add to message",v->addMenu());addIcon(actions,plus);
        modelLabel=text(p==null?"Provider removed":current.model,13,fg);modelLabel.setSingleLine(true);modelLabel.setEllipsize(TextUtils.TruncateAt.END);modelLabel.setGravity(Gravity.CENTER_VERTICAL);
        modelLabel.setMinHeight(dp(48));modelLabel.setContentDescription(p==null?"Provider removed":"Model "+current.model+". Select model");modelLabel.setOnClickListener(v->chooseModel());actions.addView(modelLabel,weight());
        mic=icon("♩","On-device dictation",v->dictate());addIcon(actions,mic);send=new GlyphButton("↑",onBlue);send.setBackground(shape(blue,24));send.setContentDescription("Send message");send.setOnClickListener(v->sendOrStop());addIcon(actions,send);
        bottom.addView(actions,fill(48));LinearLayout.LayoutParams bp=fill(-2);bp.setMargins(dp(10),dp(4),dp(10),dp(8));layout.addView(bottom,bp);
        layout.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob)->{
            int inset=MobileUiPolicy.contentInset(r-l,dp(780),dp(10));
            if(bp.leftMargin!=inset){bp.leftMargin=inset;bp.rightMargin=inset;bottom.setLayoutParams(bp);}
        });
        present(layout);syncControls();refreshLocation();transcript.post(()->{if(transcript!=null)transcript.fullScroll(View.FOCUS_DOWN);});
    }
    private TextView message(String role,String value,String status){
        boolean user="user".equals(role);LinearLayout item=column();item.setPadding(dp(12),dp(10),dp(12),dp(10));item.setBackground(shape(user?high:Color.TRANSPARENT,16));
        TextView name=text(user?"You":"Accord",11,muted);item.addView(name);gap(item,5);
        TextView t=text("",15,fg);t.setText(user?(value==null?"":value):markdown(value));t.setTextIsSelectable(true);t.setLineSpacing(dp(2),1.08f);item.addView(t,fill(-2));
        if(status!=null&&!"complete".equals(status)){TextView sub=text("pending".equals(status)?"Generating…":status,12,muted);item.addView(sub,fill(-2));}
        if(!user&&value!=null&&!value.isEmpty()&&!"pending".equals(status)){
            LinearLayout actions=row();Button copy=icon("▣","Copy response",v->copyText("Accord response",value));addIcon(actions,copy);item.addView(actions,fill(48));
        }
        LinearLayout.LayoutParams lp=fill(-2);lp.bottomMargin=dp(7);if(user)lp.leftMargin=dp(30);messages.addView(item,lp);return t;
    }
    private static String usageText(java.util.List<PhoneChatRepository.Usage> reports){
        StringBuilder text=new StringBuilder();
        for(int i=0;i<reports.size();i++){
            PhoneChatRepository.Usage u=reports.get(i);if(u==null)continue;
            String fields=PhoneChatUiPolicy.reportedUsage(u.input,u.output,u.total,u.reasoning,u.cacheRead,u.cacheWrite);
            if(fields.isEmpty())continue;
            if(text.length()>0)text.append("\n");
            text.append("Provider-reported tokens · ").append(protocolName(u.protocol));
            if(reports.size()>1)text.append(" · round ").append(i+1);
            text.append(": ").append(fields);
        }return text.toString();
    }
    private void addUsage(LinearLayout parent,java.util.List<PhoneChatRepository.Usage> reports){
        String value=usageText(reports);if(value.isEmpty())return;
        TextView usage=text(value,12,muted);usage.setPadding(dp(12),0,dp(12),dp(9));parent.addView(usage,fill(-2));
    }
    private void copyText(String label,String value){
        ClipboardManager cb=(ClipboardManager)activity.getSystemService(Context.CLIPBOARD_SERVICE);if(cb!=null)cb.setPrimaryClip(ClipData.newPlainText(label,value));
    }
    private CharSequence markdown(String value){
        if(value==null||value.isEmpty())return "";
        android.text.SpannableStringBuilder out=new android.text.SpannableStringBuilder();
        boolean code=false;String[] lines=value.split("\n",-1);
        for(int i=0;i<lines.length;i++){
            String line=lines[i];if(line.startsWith("```")){code=!code;continue;}
            int start=out.length();String content=line;
            if(!code&&content.startsWith("#"))content=content.replaceFirst("^#{1,6}\\s+","");
            if(code)out.append(content);else appendInline(out,content);
            if(i<lines.length-1)out.append("\n");
            if(out.length()>start){
                if(code){out.setSpan(new android.text.style.TypefaceSpan("monospace"),start,out.length(),android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);out.setSpan(new android.text.style.BackgroundColorSpan(panel),start,out.length(),android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);}
                else if(line.startsWith("#"))out.setSpan(new android.text.style.StyleSpan(Typeface.BOLD),start,out.length(),android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            }
        }return out;
    }
    private void appendInline(android.text.SpannableStringBuilder out,String line){
        java.util.regex.Matcher m=java.util.regex.Pattern.compile("(\\*\\*[^*]+\\*\\*|`[^`]+`)").matcher(line);int offset=0;
        while(m.find()){out.append(line.substring(offset,m.start()));String token=m.group();int start=out.length();
            if(token.startsWith("**")){out.append(token.substring(2,token.length()-2));out.setSpan(new android.text.style.StyleSpan(Typeface.BOLD),start,out.length(),android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);}
            else {out.append(token.substring(1,token.length()-1));out.setSpan(new android.text.style.TypefaceSpan("monospace"),start,out.length(),android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);}
            offset=m.end();
        }out.append(line.substring(offset));
    }
    private void addToolCard(LinearLayout parent,PhoneChatStore.ToolActivity item){
        LinearLayout card=column();card.setPadding(dp(12),dp(10),dp(12),dp(10));card.setBackground(shape(panel,10));
        LinearLayout title=row();TextView name=text(item.name,13,fg);title.addView(name,weight());title.addView(text(item.status,12,muted));card.addView(title,fill(-2));
        if(item.detail!=null&&!item.detail.isEmpty()){TextView detail=text(item.detail,13,muted);detail.setTypeface(Typeface.MONOSPACE);detail.setTextIsSelectable(true);detail.setMaxLines(8);card.addView(detail,fill(-2));
            LinearLayout actions=row();Button copy=icon("▣","Copy tool activity",v->copyText("Tool activity",item.detail));addIcon(actions,copy);
            Button full=button("View details","View complete tool activity",false,v->{ScrollView scroll=new ScrollView(activity);TextView value=text(item.detail,13,fg);value.setTypeface(Typeface.MONOSPACE);value.setTextIsSelectable(true);value.setPadding(dp(16),dp(10),dp(16),dp(10));scroll.addView(value);
                new AlertDialog.Builder(activity).setTitle(item.name).setView(scroll).setNegativeButton("Close",null).show();});actions.addView(full,new LinearLayout.LayoutParams(0,dp(48),1));card.addView(actions,fill(48));}
        LinearLayout.LayoutParams lp=fill(-2);lp.bottomMargin=dp(6);parent.addView(card,lp);
    }
    private void syncControls(){
        if(composer==null||selected==null||send==null)return;
        boolean running=selected.id.equals(runningId),available=profile(selected.profileId)!=null;
        composer.setEnabled(!running&&available);plus.setEnabled(!running&&available);mic.setEnabled(!running&&available);
        send.setText(running?"■":"↑");send.setContentDescription(running?"Stop generation":"Send message");send.setEnabled(running||!operation&&PhoneChatUiPolicy.canSend(selected.id,runningId,available,draftText,PhoneChatRepository.MAX_USER_BYTES));send.setAlpha(send.isEnabled()?1f:.45f);
        if(!running&&runningId!=null&&notice.isEmpty())report("Another conversation is generating.");
        else if(!running&&runningId==null&&"Another conversation is generating.".equals(notice))report("");
    }
    private Location location(String id){
        if(id==null||id.isEmpty())return new Location("","None","Chat only · no workspace tools",true,null);
        for(Location l:host.locations())if(id.equals(l.id))return l;
        return new Location(id,"Unavailable location","Location removed or authorization expired",false,null);
    }
    private void refreshLocation(){
        if(selected==null||locationLabel==null||locationStatus==null)return;
        Location target=location(selected.workspaceId);
        locationLabel.setText("⌁  "+target.label);locationStatus.setText(target.status);
        locationStatus.setTextColor(target.available?muted:red);
        boolean justReady=target.id.equals("embedded-linux")&&target.id.equals(previousLocationId)&&!previousLocationStatus.startsWith("Running")&&target.status.startsWith("Running");
        previousLocationId=target.id;previousLocationStatus=target.status;
        if(justReady&&runningId==null)host.checkLocation(target.id,false,()->refreshLocation());
    }
    private void chooseLocation(){
        if(selected==null||!PhoneChatUiPolicy.canChangeExecution(runningId,operation)){toast("Stop the current request before changing location.");return;}
        List<Location> targets=new ArrayList<>();targets.add(location(""));targets.addAll(host.locations());
        String[] options=new String[targets.size()];int active=0;
        for(int i=0;i<targets.size();i++){Location l=targets.get(i);options[i]=l.label+"\n"+l.status;if(l.id.equals(selected.workspaceId))active=i;}
        final String chat=selected.id;new AlertDialog.Builder(activity).setTitle("Execution location").setSingleChoiceItems(options,active,(d,i)->{
            d.dismiss();Location target=targets.get(i);
            if(!target.id.equals(selected.workspaceId)){operation=true;syncControls();final int epoch=navigationEpoch;flushDraft();
                data.execute(()->{try{PhoneChatStore.Chat updated=store.attachWorkspace(chat,target.id);ui.post(()->{operation=false;
                    if(!destroyed&&PhoneChatUiPolicy.acceptsNavigation(visible,navigationEpoch,epoch)&&selected!=null&&chat.equals(selected.id)){
                        selected=updated;refreshLocation();syncControls();if(!target.id.isEmpty())host.checkLocation(target.id,true,()->refreshLocation());
                        if(!target.available&&target.id.equals("embedded-linux"))toast("Debian is not ready. Open runtime settings to start it.");
                    }reload();
                });}catch(Exception e){ui.post(()->{operation=false;report("Location could not be changed.");syncControls();});}});
            }else if(!target.id.isEmpty())host.checkLocation(target.id,true,()->refreshLocation());
        }).setNegativeButton("Cancel",null).setNeutralButton("Debian status",(d,w)->host.openLinux()).show();
    }
    private void sendOrStop(){
        if(selected==null)return;if(selected.id.equals(runningId)){rejectApproval();if(cancellation!=null)cancellation.cancel();return;}
        if(!PhoneChatUiPolicy.canSend(selected.id,runningId,profile(selected.profileId)!=null,draftText,PhoneChatRepository.MAX_USER_BYTES)||operation)return;
        Location target=location(selected.workspaceId);
        if(!target.id.isEmpty()&&!target.available){
            new AlertDialog.Builder(activity).setTitle("Workspace not ready").setMessage(target.label+"\n"+target.status+"\n\nWait, or explicitly send this message without workspace tools. Your selected location will stay unchanged.")
                .setNegativeButton("Wait",null).setNeutralButton("Check access",(d,w)->host.checkLocation(target.id,true,()->refreshLocation())).setPositiveButton("Send text only",(d,w)->dispatch(true)).show();return;
        }
        dispatch(false);
    }
    private void dispatch(boolean textOnly){
        if(selected==null||operation||!PhoneChatUiPolicy.canSend(selected.id,runningId,profile(selected.profileId)!=null,draftText,PhoneChatRepository.MAX_USER_BYTES))return;
        final String id=selected.id,text=draftText.trim();final Location target=location(selected.workspaceId);
        if(!textOnly&&!target.id.isEmpty()&&(!target.available||target.connect==null)){report("Selected workspace is not available. No request was sent.");return;}
        if(text.getBytes(java.nio.charset.StandardCharsets.UTF_8).length>PhoneChatRepository.MAX_USER_BYTES){report("Message exceeds 16 KiB.");return;}
        voice.cancel();flushDraft();notice=textOnly&&!target.id.isEmpty()?"Text only for this turn · workspace remains attached":"";runningId=id;runningText=text;streamed="";liveTools.clear();liveUsage.clear();draftText="";draftChat=null;render();
        final PhoneChatClient.Cancellation stop=new PhoneChatClient.Cancellation();cancellation=stop;
        data.execute(()->{
            try{store.saveDraft(id,text);}catch(Exception e){ui.post(()->finishSend(id,null,"Draft could not be saved; nothing sent."));return;}
            if(destroyed)return;
            network.execute(()->{
                try{
                    WorkspaceExecutionClient workspace=textOnly||target.id.isEmpty()?null:target.connect.call();
                    PhoneChatStore.Chat c=PhoneChatClient.send(store,id,text,workspace,textOnly,stop,new PhoneChatClient.Listener(){
                        public void onDelta(String delta){ui.post(()->{
                            if(destroyed||!id.equals(runningId))return;streamed+=delta;
                            if(!streamPaintQueued){streamPaintQueued=true;ui.postDelayed(()->{
                                streamPaintQueued=false;
                                if(!destroyed&&id.equals(runningId)&&visible&&"chat".equals(screen)&&selected!=null&&id.equals(selected.id)&&streamText!=null){
                                    boolean follow=transcript.getScrollY()+transcript.getHeight()>=messages.getHeight()-dp(48);
                                    streamText.setText(markdown(streamed));if(follow)transcript.post(()->transcript.fullScroll(View.FOCUS_DOWN));
                                }
                            },50);}
                        });}
                        public void onTool(PhoneChatStore.ToolActivity item){ui.post(()->{
                            if(destroyed||!id.equals(runningId))return;liveTools.put(item.id,item);
                            if(visible&&selected!=null&&id.equals(selected.id)&&toolCards!=null){toolCards.removeAllViews();for(PhoneChatStore.ToolActivity value:liveTools.values())addToolCard(toolCards,value);}
                        });}
                        public void onUsage(PhoneChatRepository.Usage usage){ui.post(()->{
                            if(destroyed||!id.equals(runningId)||usage==null)return;liveUsage.add(usage);
                            if(visible&&selected!=null&&id.equals(selected.id)&&liveUsageView!=null){String reported=usageText(liveUsage);liveUsageView.setText(reported);liveUsageView.setVisibility(reported.isEmpty()?View.GONE:View.VISIBLE);}
                        });}
                        public boolean approveTool(String name,String description,PhoneChatClient.Cancellation cancel)throws Exception{return waitForApproval(id,target.label+(target.origin.isEmpty()?"":" · "+target.origin),name,description,cancel);}
                    });
                    ui.post(()->finishSend(id,c,""));
                }catch(Exception ex){PhoneChatStore.Chat result=null;String recovered="";
                    try{result=store.chat(id);recovered=store.draft(id);}catch(Exception ignored){}
                    final PhoneChatStore.Chat saved=result;final String draft=recovered;final String error=requestError(ex);ui.post(()->{
                        if(selected!=null&&id.equals(selected.id)&&!draft.isEmpty()){draftChat=id;draftText=draft;}
                        finishSend(id,saved,stop.isCancelled()?"Generation stopped.":error);
                    });
                }
            });
        });
    }
    private boolean waitForApproval(String chat,String target,String name,String description,PhoneChatClient.Cancellation cancel)throws Exception{
        java.util.concurrent.CountDownLatch latch=new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.atomic.AtomicBoolean approved=new java.util.concurrent.atomic.AtomicBoolean(false);
        ui.post(()->{
            if(destroyed||!PhoneChatUiPolicy.approvalAllowed(foreground,visible,selected==null?null:selected.id,runningId,chat,cancel.isCancelled())){latch.countDown();return;}
            rejectApproval();approvalLatch=latch;
            LinearLayout body=column();body.setPadding(dp(20),dp(12),dp(20),dp(12));
            TextView targetText=text("Target: "+target,14,fg);body.addView(targetText,fill(-2));gap(body,8);
            TextView command=text(name+"\n"+description,14,fg);command.setTextIsSelectable(true);command.setTypeface(Typeface.MONOSPACE);body.addView(command,fill(-2));
            ScrollView scroll=new ScrollView(activity);scroll.addView(body);AlertDialog dialog=new AlertDialog.Builder(activity).setTitle("Approve workspace action?").setView(scroll)
                .setNegativeButton("Deny",(d,w)->latch.countDown()).setPositiveButton("Approve this action",(d,w)->{if(PhoneChatUiPolicy.approvalAllowed(foreground,visible,selected==null?null:selected.id,runningId,chat,cancel.isCancelled())){approved.set(true);}latch.countDown();}).create();
            approvalDialog=dialog;dialog.setOnDismissListener(d->{if(approvalDialog==dialog){approvalDialog=null;approvalLatch=null;}latch.countDown();});dialog.show();
        });
        long end=System.nanoTime()+java.util.concurrent.TimeUnit.MINUTES.toNanos(2);
        while(!cancel.isCancelled()&&System.nanoTime()<end){if(latch.await(200,java.util.concurrent.TimeUnit.MILLISECONDS))return approved.get()&&!cancel.isCancelled();}
        ui.post(()->{if(approvalLatch==latch)rejectApproval();});return false;
    }
    private static String requestError(Exception error){
        String message=error.getMessage();
        if(message!=null){
            if(message.startsWith("Attached workspace tools are unavailable"))return "Selected workspace tools are unavailable. Check access or explicitly choose text-only.";
            if(message.startsWith("Attached workspace is unavailable")||message.startsWith("Workspace rejected")||message.startsWith("Workspace operation timed out"))return "Workspace request did not complete. Check location status; do not retry an uncertain operation automatically.";
            if(message.startsWith("Provider rejected authorization"))return "Provider rejected access. Check the API key and model.";
            if(message.startsWith("Provider rate limit"))return "Provider rate limit reached. Retry manually later.";
            if(message.startsWith("Provider TLS verification"))return "Provider TLS verification failed. Check the HTTPS endpoint.";
            if(message.startsWith("Provider timed out"))return "Provider timed out. The request was not retried.";
            if(message.startsWith("Provider redirected"))return "Redirect blocked. Check the exact HTTPS API base URL.";
            if(message.startsWith("Provider reached its output limit"))return "Provider output limit reached. Partial answer was saved.";
        }
        return "Request did not complete. Review saved history before retrying.";
    }
    private void finishSend(String id,PhoneChatStore.Chat result,String info){
        if(destroyed)return;String oldText=runningText;runningId=null;runningText="";streamed="";liveTools.clear();liveUsage.clear();rejectApproval();cancellation=null;
        if(selected!=null&&id.equals(selected.id)){if(result!=null)selected=result;else {draftChat=id;draftText=oldText;flushDraft();}
            notice=info;if(visible&&"chat".equals(screen)){render();if(!selected.workspaceId.isEmpty()&&info.toLowerCase(java.util.Locale.ROOT).contains("workspace"))host.checkLocation(selected.workspaceId,false,()->refreshLocation());}}
        else if(visible&&"chat".equals(screen))syncControls();
        reload();
    }
    private void chatOptions(){
        if(selected==null)return;final PhoneChatStore.Chat c=selected;
        new AlertDialog.Builder(activity).setTitle("Conversation").setItems(new String[]{"Copy latest response","Choose model","Remove chat"},(d,i)->{
            if(i==0){for(int n=c.messages.size()-1;n>=0;n--){PhoneChatStore.Message m=c.messages.get(n);if("assistant".equals(m.role)){ClipboardManager clipboard=(ClipboardManager)activity.getSystemService(Context.CLIPBOARD_SERVICE);if(clipboard!=null)clipboard.setPrimaryClip(ClipData.newPlainText("Accord response",m.text));return;}}toast("No completed response to copy.");}
            else if(i==1)chooseModel();
            else if(c.id.equals(runningId))toast("Stop the generation before removing the chat.");
            else new AlertDialog.Builder(activity).setTitle("Remove this phone chat?").setMessage("This removes this conversation and draft only. Workspace files and old workspace histories remain intact.").setNegativeButton("Cancel",null)
                .setPositiveButton("Remove",(dialog,w)->data.execute(()->{try{store.removeChat(c.id);ui.post(()->{if(destroyed)return;if(visible&&selected!=null&&c.id.equals(selected.id)){draftChat=null;draftText="";showHome();}else reload();});}catch(Exception e){ui.post(()->toast("Unable to remove chat."));}})).show();
        }).setNegativeButton("Close",null).show();
    }
    private void addMenu(){
        if(selected==null||composer==null||selected.id.equals(runningId))return;
        String[] items=selected.workspaceId.isEmpty()?new String[]{"Attach UTF-8 text file","Clear draft"}:new String[]{"Attach UTF-8 text file","Clear draft","Send this message without workspace tools"};
        new AlertDialog.Builder(activity).setTitle("Add to message").setItems(items,(d,i)->{
            if(i==0){attachmentChat=selected.id;try{activity.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("text/*").addCategory(Intent.CATEGORY_OPENABLE),PICK_TEXT);}catch(Exception e){attachmentChat=null;toast("No file picker available.");}}
            else if(i==2){new AlertDialog.Builder(activity).setTitle("Send without tools for this turn?").setMessage("Your workspace remains attached; only this message runs as text chat.").setNegativeButton("Cancel",null).setPositiveButton("Send text only",(x,y)->dispatch(true)).show();}
            else new AlertDialog.Builder(activity).setTitle("Clear unsent text?").setNegativeButton("Cancel",null).setPositiveButton("Clear",(x,y)->{if(composer!=null)composer.setText("");}).show();
        }).show();
    }
    void onAttachment(Uri uri){
        final String id=attachmentChat;attachmentChat=null;if(id==null||uri==null||!"content".equals(uri.getScheme()))return;
        data.execute(()->{try(java.io.InputStream in=activity.getContentResolver().openInputStream(uri)){
            if(in==null)throw new java.io.IOException();java.io.ByteArrayOutputStream out=new java.io.ByteArrayOutputStream();byte[] buffer=new byte[4096];int n;
            while((n=in.read(buffer))!=-1){if(out.size()+n>PhoneChatRepository.MAX_USER_BYTES)throw new java.io.IOException();out.write(buffer,0,n);}
            String value=java.nio.charset.StandardCharsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(out.toByteArray())).toString();if(value.indexOf('\0')>=0)throw new java.io.IOException();
            ui.post(()->{if(visible&&selected!=null&&id.equals(selected.id)&&composer!=null&&!id.equals(runningId)){
                String combined=PhoneChatUiPolicy.attach(composer.getText().toString(),value,PhoneChatRepository.MAX_USER_BYTES);if(combined==null){report("Combined prompt exceeds 16 KiB.");return;}composer.setText(combined);composer.setSelection(composer.length());
            }});
        }catch(Exception e){ui.post(()->report("Choose a UTF-8 text file no larger than 16 KiB."));}});
    }
    private void dictate(){
        if(selected==null||composer==null)return;final String id=selected.id;
        voice.toggle(new PhoneChatVoice.Listener(){
            public void state(String value){if(visible&&selected!=null&&id.equals(selected.id)){if(mic!=null){mic.setText(value.isEmpty()?"♩":"■");mic.setContentDescription(value.isEmpty()?"On-device dictation":"Stop on-device dictation");}if(!value.isEmpty())report(value);else report("");}}
            public void result(String text){if(visible&&selected!=null&&id.equals(selected.id)&&composer!=null&&!id.equals(runningId)){int i=Math.max(0,composer.getSelectionStart());composer.getText().insert(i,text);}}
            public void error(String message){report(message);if(mic!=null)mic.setText("♩");}
        });
    }
    private void report(String value){notice=value;if(banner!=null){banner.setText(value);banner.setVisibility(value.isEmpty()?View.GONE:View.VISIBLE);}else if(!value.isEmpty()&&visible)toast(value);}
    private void toast(String text){if(!destroyed&&visible)Toast.makeText(activity,text,Toast.LENGTH_SHORT).show();}
    private void leaveEditor(){voice.cancel();flushDraft();if(composer!=null){try{InputMethodManager ime=(InputMethodManager)activity.getSystemService(Context.INPUT_METHOD_SERVICE);if(ime!=null)ime.hideSoftInputFromWindow(composer.getWindowToken(),0);}catch(RuntimeException ignored){}}composer=null;}
    private void scheduleDraft(){if(saveLater!=null)ui.removeCallbacks(saveLater);saveLater=()->{saveLater=null;flushDraft();};ui.postDelayed(saveLater,250);}
    private void flushDraft(){
        if(saveLater!=null){ui.removeCallbacks(saveLater);saveLater=null;}
        if(store==null||draftChat==null||destroyed)return;String id=draftChat,value=draftText;
        if(value.getBytes(java.nio.charset.StandardCharsets.UTF_8).length>PhoneChatRepository.MAX_USER_BYTES){report("Draft exceeds 16 KiB. Shorten it before sending.");return;}
        data.execute(()->{try{store.saveDraft(id,value);}catch(Exception e){ui.post(()->{if(visible&&selected!=null&&id.equals(selected.id))report("Draft could not be saved locally.");});}});
    }
}
