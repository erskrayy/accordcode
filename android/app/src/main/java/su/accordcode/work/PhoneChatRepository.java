package su.accordcode.work;

import java.io.*;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.SecureRandom;
import java.util.*;
import javax.crypto.Cipher;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import org.json.*;

/** Dedicated encrypted, bounded phone-chat repository. No guest or workspace credentials. */
class PhoneChatRepository {
    static final int MAX_USER_BYTES=16*1024, MAX_ASSISTANT_BYTES=64*1024;
    private static final int MAX_BYTES=4*1024*1024, MAX_PROFILES=32, MAX_CHATS=128, MAX_MESSAGES=128;
    private static final byte[] MAGIC="ACCORD-PHONE-CHAT-1".getBytes(StandardCharsets.US_ASCII);
    private final File file;
    private final SecretKey key;
    private JSONObject state;
    private final Set<String> active=new HashSet<>();

    public static final class Profile {
        public final String id,name,baseUrl,model,protocol,authKind;
        Profile(JSONObject o){id=o.optString("id");name=o.optString("name");baseUrl=o.optString("baseUrl");model=o.optString("model");protocol=o.optString("protocol","chat_completions");authKind=o.optString("authKind","api_key");}
    }
    public static final class ToolActivity {
        public final String id,name,status,detail;
        ToolActivity(String id,String name,String status,String detail){this.id=id;this.name=name;this.status=status;this.detail=detail;}
        ToolActivity(JSONObject o){this(o.optString("id"),o.optString("name"),o.optString("status"),o.optString("detail"));}
        JSONObject json()throws Exception{return new JSONObject().put("id",id).put("name",name).put("status",status).put("detail",detail);}
    }
    public static final class Usage {
        public final String protocol;
        public final Long input,output,total,reasoning,cacheRead,cacheWrite;
        Usage(JSONObject o){protocol=o.optString("protocol");input=count(o,"input");output=count(o,"output");total=count(o,"total");reasoning=count(o,"reasoning");cacheRead=count(o,"cacheRead");cacheWrite=count(o,"cacheWrite");}
        private static Long count(JSONObject o,String field){Object v=o.opt(field);if(!(v instanceof Number))return null;try{long n=new java.math.BigDecimal(v.toString()).longValueExact();return n>=0?n:null;}catch(Exception e){return null;}}
    }
    public static final class Message {
        public final String role,text,status;
        public final List<ToolActivity> tools;public final List<Usage> usage;
        Message(JSONObject o){role=o.optString("role");text=o.optString("text");status=o.optString("status");List<ToolActivity> out=new ArrayList<>();JSONArray a=o.optJSONArray("tools");if(a!=null)for(int i=0;i<a.length();i++)out.add(new ToolActivity(a.optJSONObject(i)));tools=Collections.unmodifiableList(out);List<Usage> reports=new ArrayList<>();JSONArray u=o.optJSONArray("usage");if(u!=null)for(int i=0;i<u.length();i++)reports.add(new Usage(u.optJSONObject(i)));usage=Collections.unmodifiableList(reports);}
    }
    public static final class Chat {
        public final String id,profileId,title,model,workspaceId;
        public final long updatedAt;
        public final List<Message> messages;
        Chat(JSONObject o){id=o.optString("id");profileId=o.optString("profileId");title=o.optString("title");model=o.optString("model");workspaceId=o.optString("workspaceId");updatedAt=o.optLong("updatedAt");
            List<Message> rows=new ArrayList<>(); JSONArray a=o.optJSONArray("messages");if(a!=null)for(int i=0;i<a.length();i++)rows.add(new Message(a.optJSONObject(i)));
            messages=Collections.unmodifiableList(rows);}
    }
    static final class Request {
        final String chatId,baseUrl,model,apiKey,workspaceId,protocol;
        final JSONArray messages;
        Request(String chatId,String baseUrl,String model,String apiKey,String workspaceId,JSONArray messages,String protocol){this.protocol=protocol;this.chatId=chatId;this.baseUrl=baseUrl;this.model=model;this.apiKey=apiKey;this.workspaceId=workspaceId;this.messages=messages;}
    }
    PhoneChatRepository(File file,SecretKey key) throws Exception {
        this.file=file;this.key=key;
        try {
            if(Files.exists(file.toPath(),LinkOption.NOFOLLOW_LINKS)) {
                if(!Files.isRegularFile(file.toPath(),LinkOption.NOFOLLOW_LINKS)||Files.size(file.toPath())>MAX_BYTES+128)throw new IOException();
                byte[] encrypted=Files.readAllBytes(file.toPath());state=decode(encrypted);Arrays.fill(encrypted,(byte)0);
            } else state=new JSONObject().put("version",1).put("profiles",new JSONArray()).put("chats",new JSONArray());
            validate(state);
            JSONObject recovered=copy();boolean changed=false;
            JSONArray chats=recovered.getJSONArray("chats");
            for(int i=0;i<chats.length();i++){
                JSONObject chat=chats.getJSONObject(i);JSONObject profile=find(profiles(recovered),chat.getString("profileId"));
                if(!chat.has("model")){chat.put("model",profile==null?"":profile.optString("model"));changed=true;}
                if(!chat.has("workspaceId")){chat.put("workspaceId","");changed=true;}
                JSONArray rows=chat.getJSONArray("messages");
                if(rows.length()>0){JSONObject last=rows.getJSONObject(rows.length()-1);if("pending".equals(last.optString("status"))){last.put("status",last.optString("text").isEmpty()?"failed":"partial");JSONArray traces=last.optJSONArray("tools");if(traces!=null)for(int j=0;j<traces.length();j++){JSONObject trace=traces.getJSONObject(j);if(Arrays.asList("preparing","awaiting_approval","running").contains(trace.optString("status")))trace.put("status","unconfirmed");}changed=true;}}
            }
            if(changed)save(recovered);
        } catch(Exception ignored){throw new IOException("Phone chat storage is unavailable or damaged. Existing data was not reset.");}
    }
    private static int bytes(String s){return s.getBytes(StandardCharsets.UTF_8).length;}
    private static String id(){return UUID.randomUUID().toString();}
    private static String text(String value,int max,String label){if(value==null||value.trim().isEmpty()||bytes(value)>max)throw new IllegalArgumentException(label);return value;}
    static String baseUrl(String raw){
        final String hint="Use an HTTPS API base URL without credentials, query, fragment or loopback address.";
        try{
            String v=raw.trim(); URI u=new URI(v);String host=u.getHost();String scheme=u.getScheme();String path=u.getRawPath();
            if(v.length()>2048||!"https".equalsIgnoreCase(scheme)||host==null||u.isOpaque()||u.getRawUserInfo()!=null||u.getRawQuery()!=null||u.getRawFragment()!=null||u.getPort()==0||u.getPort()>65535||host.endsWith(".")||v.indexOf('\\')>=0||v.chars().anyMatch(c->c<33||c>126))throw new Exception();
            host=host.toLowerCase(Locale.ROOT);
            if(host.equals("localhost")||host.endsWith(".localhost")||!host.contains(".")||host.startsWith("[")||host.matches("[0-9.]+")||host.endsWith(".local")||host.endsWith(".internal"))throw new Exception();
            String authority=host+(u.getPort()<0?"":":"+u.getPort());if(!authority.equalsIgnoreCase(u.getRawAuthority()))throw new Exception();
            if(path==null)path="";
            if(path.indexOf('%')>=0||path.contains("//")||Arrays.stream(path.split("/",-1)).anyMatch(p->p.equals(".")||p.equals("..")))throw new Exception();
            while(path.endsWith("/"))path=path.substring(0,path.length()-1);
            if(path.endsWith("/chat/completions"))path=path.substring(0,path.length()-"/chat/completions".length());
            return "https://"+host+(u.getPort()<0||u.getPort()==443?"":":"+u.getPort())+path;
        }catch(Exception e){throw new IllegalArgumentException(hint);}
    }
    private static String name(String raw){String n=text(raw,120,"Enter a connection name (1–120 UTF-8 bytes).").trim();if(n.chars().anyMatch(Character::isISOControl))throw new IllegalArgumentException("Connection name contains control characters.");return n;}
    private static String model(String raw){String m=text(raw,256,"Enter the exact model ID.").trim();if(m.chars().anyMatch(c->Character.isWhitespace(c)||Character.isISOControl(c)))throw new IllegalArgumentException("Enter one exact model ID.");return m;}
    static String protocolBase(String raw,String protocol){String base=baseUrl(raw);String suffix="anthropic_messages".equals(protocol)?"/messages":"openai_responses".equals(protocol)?"/responses":"/chat/completions";if(base.endsWith(suffix))base=base.substring(0,base.length()-suffix.length());return base;}
    static String protocol(String raw){if(!Arrays.asList("chat_completions","anthropic_messages","openai_responses").contains(raw))throw new IllegalArgumentException("Select a supported API protocol.");return raw;}
    private static String secret(String raw){if(raw==null||raw.isEmpty()||raw.length()>4096||raw.chars().anyMatch(c->c<33||c>126))throw new IllegalArgumentException("Enter a valid API key.");return raw;}
    private static JSONObject find(JSONArray a,String id){if(id!=null)for(int i=0;i<a.length();i++){JSONObject o=a.optJSONObject(i);if(o!=null&&id.equals(o.optString("id")))return o;}return null;}
    private static JSONObject require(JSONArray a,String id,String message)throws Exception{JSONObject o=find(a,id);if(o==null)throw new IOException(message);return o;}
    private static JSONArray without(JSONArray a,String id){JSONArray out=new JSONArray();for(int i=0;i<a.length();i++){JSONObject o=a.optJSONObject(i);if(!id.equals(o.optString("id")))out.put(o);}return out;}
    private JSONObject copy()throws Exception{return new JSONObject(state.toString());}
    private static JSONArray profiles(JSONObject s)throws Exception{return s.getJSONArray("profiles");}
    private static JSONArray chats(JSONObject s)throws Exception{return s.getJSONArray("chats");}
    private void validate(JSONObject s)throws Exception{
        if(s.getInt("version")!=1||profiles(s).length()>MAX_PROFILES||chats(s).length()>MAX_CHATS)throw new IOException();
        Set<String> ids=new HashSet<>();JSONArray profiles=profiles(s);
        for(int i=0;i<profiles.length();i++){JSONObject p=profiles.getJSONObject(i);if(!validId(p.getString("id"))||!ids.add(p.getString("id")))throw new IOException();name(p.getString("name"));baseUrl(p.getString("baseUrl"));model(p.getString("model"));protocol(p.optString("protocol","chat_completions"));String auth=p.optString("authKind","api_key");if(!auth.equals("api_key")&&!(auth.equals("openrouter_oauth")&&p.getString("baseUrl").equals("https://openrouter.ai/api/v1")&&p.optString("protocol").equals("chat_completions")))throw new IOException();if(auth.equals("openrouter_oauth")){String sealed=p.getString("apiKey");if(sealed.isEmpty()||sealed.length()>8192||!sealed.matches("[A-Za-z0-9+/=_-]+"))throw new IOException();}else secret(p.getString("apiKey"));}
        ids.clear();JSONArray chats=chats(s);
        for(int i=0;i<chats.length();i++){
            JSONObject c=chats.getJSONObject(i);if(!validId(c.getString("id"))||!ids.add(c.getString("id"))||!validId(c.getString("profileId")))throw new IOException();
            if(bytes(c.getString("title"))>240||bytes(c.optString("draft"))>MAX_USER_BYTES)throw new IOException();c.getLong("updatedAt");
            String selected=c.optString("model");if(!selected.isEmpty())model(selected);workspaceId(c.optString("workspaceId"));
            JSONArray rows=c.getJSONArray("messages");if(rows.length()>MAX_MESSAGES||rows.length()%2!=0)throw new IOException();
            for(int j=0;j<rows.length();j++){
                JSONObject m=rows.getJSONObject(j);String role=m.getString("role"),status=m.getString("status"),value=m.getString("text");
                if(j%2==0){if(!role.equals("user")||!status.equals("complete")||value.trim().isEmpty()||bytes(value)>MAX_USER_BYTES)throw new IOException();}
                else if(!role.equals("assistant")||!Arrays.asList("complete","partial","failed","cancelled","pending").contains(status)||bytes(value)>MAX_ASSISTANT_BYTES||(status.equals("pending")&&j!=rows.length()-1))throw new IOException();
                JSONArray usage=m.optJSONArray("usage");if(usage!=null){if(j%2==0||usage.length()>8)throw new IOException();for(int k=0;k<usage.length();k++)protocol(usage.getJSONObject(k).getString("protocol"));}
                JSONArray traces=m.optJSONArray("tools");if(traces!=null){if(j%2==0||traces.length()>24)throw new IOException();Set<String> toolIds=new HashSet<>();for(int k=0;k<traces.length();k++){ToolActivity t=new ToolActivity(traces.getJSONObject(k));validateTool(t);if(!toolIds.add(t.id))throw new IOException();}}
            }
        }
    }
    private static String workspaceId(String id){if(id==null||id.isEmpty())return "";if(id.length()>128||!id.matches("[A-Za-z0-9._-]+"))throw new IllegalArgumentException("Invalid workspace selection.");return id;}
    private static void validateTool(ToolActivity t)throws IOException{if(t.id==null||!t.id.matches("[A-Za-z0-9_-]{1,128}")||t.name==null||!t.name.matches("[A-Za-z0-9_-]{1,64}")||!Arrays.asList("preparing","awaiting_approval","running","done","error","denied","unconfirmed").contains(t.status)||t.detail==null||bytes(t.detail)>4096)throw new IOException("Invalid workspace tool activity.");}
    private static boolean validId(String id){return id!=null&&id.matches("[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}");}
    private JSONObject decode(byte[] enc)throws Exception{
        if(enc.length<MAGIC.length+12+16||!Arrays.equals(MAGIC,Arrays.copyOf(enc,MAGIC.length)))throw new IOException();
        byte[] iv=Arrays.copyOfRange(enc,MAGIC.length,MAGIC.length+12);Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");cipher.init(Cipher.DECRYPT_MODE,key,new GCMParameterSpec(128,iv));cipher.updateAAD(MAGIC);byte[] plain=cipher.doFinal(enc,MAGIC.length+12,enc.length-MAGIC.length-12);
        try{if(plain.length>MAX_BYTES)throw new IOException();return new JSONObject(new String(plain,StandardCharsets.UTF_8));}finally{Arrays.fill(plain,(byte)0);}
    }
    private void save(JSONObject next)throws Exception{
        validate(next);byte[] plain=next.toString().getBytes(StandardCharsets.UTF_8);
        if(plain.length>MAX_BYTES){Arrays.fill(plain,(byte)0);throw new IOException("Phone chat storage limit reached. Remove an old conversation.");}
        Path temp=null;
        try{
            Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");cipher.init(Cipher.ENCRYPT_MODE,key);cipher.updateAAD(MAGIC);byte[] iv=cipher.getIV();if(iv.length!=12)throw new IOException();byte[] encrypted=cipher.doFinal(plain);
            temp=Files.createTempFile(file.getParentFile().toPath(),"phone-chat-",".tmp");
            try(FileOutputStream out=new FileOutputStream(temp.toFile())){out.write(MAGIC);out.write(iv);out.write(encrypted);out.getFD().sync();}
            Arrays.fill(encrypted,(byte)0);Files.move(temp,file.toPath(),StandardCopyOption.ATOMIC_MOVE,StandardCopyOption.REPLACE_EXISTING);state=next;
        }catch(Exception ignored){throw new IOException("Phone chat storage could not be saved. Existing data was kept.");}
        finally{Arrays.fill(plain,(byte)0);if(temp!=null)try{Files.deleteIfExists(temp);}catch(IOException ignored){}}
    }
    public synchronized List<Profile> profiles(){List<Profile> out=new ArrayList<>();JSONArray a=state.optJSONArray("profiles");for(int i=0;i<a.length();i++)out.add(new Profile(a.optJSONObject(i)));return Collections.unmodifiableList(out);}
    public synchronized Profile createProfile(String name,String url,String model,String apiKey)throws Exception{
        return createProfile(name,url,model,apiKey,"chat_completions");}
    public synchronized Profile createProfile(String name,String url,String model,String apiKey,String protocol)throws Exception{
        return createProfileInternal(name,url,model,apiKey,protocol,"api_key");}
    public synchronized Profile createOpenRouterProfile(String label,String model,String key)throws Exception{return createProfileInternal(label,"https://openrouter.ai/api/v1",model,key,"chat_completions","openrouter_oauth");}
    private Profile createProfileInternal(String name,String url,String model,String apiKey,String protocol,String authKind)throws Exception{
        JSONObject next=copy();JSONArray rows=profiles(next);if(rows.length()>=MAX_PROFILES)throw new IOException("Too many Phone chat providers. Remove an old connection.");
        String profileId=id();
        JSONObject p=new JSONObject().put("id",profileId).put("name",name(name)).put("baseUrl",protocolBase(url,protocol(protocol))).put("model",model(model)).put("protocol",protocol(protocol)).put("authKind",authKind);
        boolean oauth="openrouter_oauth".equals(authKind);try{p.put("apiKey",oauth?sealOAuthKey(profileId,secret(apiKey)):secret(apiKey));rows.put(p);save(next);return new Profile(p);}catch(Exception e){if(oauth)try{deleteOAuthKey(profileId);}catch(Exception ignored){}throw e;}
    }
    public synchronized void removeProfile(String id)throws Exception{
        JSONObject next=copy();JSONObject removed=require(profiles(next),id,"Phone chat connection not found.");
        for(String chatId:active){JSONObject c=find(chats(next),chatId);if(c!=null&&id.equals(c.optString("profileId")))throw new IOException("Stop the current Phone chat request before removing its provider.");}
        next.put("profiles",without(profiles(next),id));save(next);if("openrouter_oauth".equals(removed.optString("authKind")))try{deleteOAuthKey(id);}catch(Exception e){throw new IOException("Local provider removed; its inaccessible Keystore entry could not be cleaned up.");}
    }
    public synchronized List<Chat> chats(){List<Chat> out=new ArrayList<>();JSONArray a=state.optJSONArray("chats");for(int i=0;i<a.length();i++)out.add(new Chat(a.optJSONObject(i)));out.sort((a1,b)->Long.compare(b.updatedAt,a1.updatedAt));return Collections.unmodifiableList(out);}
    public synchronized Chat createChat(String profileId)throws Exception{
        JSONObject next=copy();JSONObject profile=require(profiles(next),profileId,"Choose a Phone chat provider first.");JSONArray rows=chats(next);if(rows.length()>=MAX_CHATS)throw new IOException("Too many Phone chat conversations. Remove an old conversation.");
        JSONObject c=new JSONObject().put("id",id()).put("profileId",profileId).put("model",profile.getString("model")).put("workspaceId","").put("title","New chat").put("updatedAt",System.currentTimeMillis()).put("draft","").put("messages",new JSONArray());rows.put(c);save(next);return new Chat(c);
    }
    public synchronized Chat attachWorkspace(String chatId,String id)throws Exception{if(active.contains(chatId))throw new IOException("Stop the current request before changing workspace.");JSONObject next=copy(),chat=require(chats(next),chatId,"Phone chat not found.");chat.put("workspaceId",workspaceId(id));save(next);return new Chat(chat);}
    public synchronized Chat selectModel(String chatId,String profileId,String modelId)throws Exception{if(active.contains(chatId))throw new IOException("Stop the current request before changing provider or model.");JSONObject next=copy(),chat=require(chats(next),chatId,"Phone chat not found.");require(profiles(next),profileId,"Choose a saved provider.");chat.put("profileId",profileId).put("model",model(modelId));save(next);return new Chat(chat);}
    protected String sealOAuthKey(String profileId,String key)throws Exception{throw new IOException("OAuth credential vault unavailable.");}
    protected String unsealOAuthKey(String profileId,String sealed)throws Exception{throw new IOException("OAuth credential vault unavailable.");}
    protected void deleteOAuthKey(String profileId)throws Exception{throw new IOException("OAuth credential vault unavailable.");}
    private String credential(JSONObject p)throws Exception{return secret("openrouter_oauth".equals(p.optString("authKind"))?unsealOAuthKey(p.getString("id"),p.getString("apiKey")):p.getString("apiKey"));}
    static final class ProviderAccess {final String url,key,protocol;ProviderAccess(String url,String key,String protocol){this.url=url;this.key=key;this.protocol=protocol;}}
    synchronized ProviderAccess providerAccess(String id)throws Exception{JSONObject p=require(profiles(state),id,"Phone chat provider not found.");return new ProviderAccess(p.getString("baseUrl"),credential(p),p.optString("protocol","chat_completions"));}
    public synchronized Chat chat(String chatId)throws Exception{return new Chat(require(chats(state),chatId,"Phone chat not found."));}
    public synchronized void removeChat(String id)throws Exception{if(active.contains(id))throw new IOException("Stop the current Phone chat request first.");JSONObject next=copy();require(chats(next),id,"Phone chat not found.");next.put("chats",without(chats(next),id));save(next);}
    public synchronized String draft(String chatId){JSONObject c=find(state.optJSONArray("chats"),chatId);return c==null?"":c.optString("draft");}
    public synchronized void saveDraft(String chatId,String text)throws Exception{if(text==null||bytes(text)>MAX_USER_BYTES)throw new IOException("Phone chat draft is too large.");JSONObject next=copy(),c=require(chats(next),chatId,"Phone chat not found.");if(text.equals(c.optString("draft")))return;c.put("draft",text);save(next);}
    private static JSONObject message(String role,String text,String status)throws Exception{return new JSONObject().put("role",role).put("text",text).put("status",status);}
    synchronized Request begin(String chatId,String text)throws Exception{return begin(chatId,text,null);}
    synchronized Request begin(String chatId,String text,Chat expected)throws Exception{
        text=text(text,MAX_USER_BYTES,"Enter a message (up to 16 KiB).");if(active.contains(chatId))throw new IOException("A Phone chat request is still in progress.");
        JSONObject next=copy(),c=require(chats(next),chatId,"Phone chat not found."),p=require(profiles(next),c.getString("profileId"),"The selected Phone chat provider was removed. Create a new chat with an existing provider.");String selectedModel=c.optString("model",p.getString("model"));if(selectedModel.isEmpty())selectedModel=p.getString("model");
        if(expected!=null&&(!expected.profileId.equals(c.getString("profileId"))||!expected.model.equals(selectedModel)||!expected.workspaceId.equals(c.optString("workspaceId"))))throw new IOException("Phone chat selection changed before sending. Review and retry.");
        String selectedKey=credential(p);JSONArray rows=c.getJSONArray("messages");if(rows.length()+2>MAX_MESSAGES)throw new IOException("This conversation is full. Start a new Phone chat.");
        // Include only complete earlier pairs. Never silently resend a failed,
        // cancelled or partially received turn to a provider.
        List<JSONObject> prior=new ArrayList<>();int used=bytes(text),count=1;
        for(int i=rows.length()-2;i>=0;i-=2){JSONObject a=rows.getJSONObject(i),b=rows.getJSONObject(i+1);if(!b.getString("status").equals("complete"))continue;int size=bytes(a.getString("text"))+bytes(b.getString("text"));if(used+size>64*1024||count+2>61)break;prior.add(0,new JSONObject().put("role","assistant").put("content",b.getString("text")));prior.add(0,new JSONObject().put("role","user").put("content",a.getString("text")));used+=size;count+=2;}
        JSONArray net=new JSONArray();for(JSONObject m:prior)net.put(m);net.put(new JSONObject().put("role","user").put("content",text));
        // Never send an accidentally pasted known provider key into any model,
        // including after switching to another account. No history is changed.
        JSONArray allProfiles=profiles(next);
        for(int i=0;i<allProfiles.length();i++){JSONObject saved=allProfiles.getJSONObject(i);String known;
            boolean selectedProfile=saved.getString("id").equals(p.getString("id"));if(selectedProfile)known=selectedKey;
            else try{known=credential(saved);}catch(Exception unavailable){continue;}
            for(int j=0;j<net.length();j++){String content=net.getJSONObject(j).getString("content");if((selectedProfile||known.length()>=8)?content.contains(known):content.trim().equals(known))throw new IOException("Message or earlier history contains saved provider authentication material. Remove it or start a new conversation.");}
        }
        if(rows.length()==0){String title=text.trim().replaceAll("\\s+"," ");if(title.length()>60){int cut=60;if(Character.isHighSurrogate(title.charAt(cut-1)))cut--;title=title.substring(0,cut)+"…";}c.put("title",title);}
        if(c.optString("draft").trim().equals(text.trim()))c.put("draft","");rows.put(message("user",text,"complete")).put(message("assistant","","pending"));c.put("updatedAt",System.currentTimeMillis());save(next);active.add(chatId);
        return new Request(chatId,p.getString("baseUrl"),selectedModel,selectedKey,c.optString("workspaceId"),net,p.optString("protocol","chat_completions"));
    }
    synchronized void checkpoint(String chatId,String value,String status)throws Exception{
        if(!active.contains(chatId))throw new IOException("Phone chat request is no longer active.");if(bytes(value)>MAX_ASSISTANT_BYTES)throw new IOException("Phone chat response limit reached.");
        JSONObject next=copy(),chat=require(chats(next),chatId,"Phone chat not found.");JSONArray rows=chat.getJSONArray("messages");JSONObject row=rows.getJSONObject(rows.length()-1);if(!"pending".equals(row.optString("status")))throw new IOException("Phone chat request is no longer pending.");
        row.put("text",value).put("status",status);chat.put("updatedAt",System.currentTimeMillis());save(next);
    }
    synchronized void checkpointTool(String chatId,ToolActivity activity)throws Exception{
        validateTool(activity);if(!active.contains(chatId))throw new IOException("Phone chat request is no longer active.");JSONObject next=copy(),chat=require(chats(next),chatId,"Phone chat not found.");JSONArray rows=chat.getJSONArray("messages");JSONObject row=rows.getJSONObject(rows.length()-1);if(!"pending".equals(row.optString("status")))throw new IOException("Phone chat request is no longer pending.");
        JSONArray tools=row.optJSONArray("tools");if(tools==null){tools=new JSONArray();row.put("tools",tools);}int index=-1;for(int i=0;i<tools.length();i++)if(activity.id.equals(tools.getJSONObject(i).optString("id"))){index=i;break;}
        if(index<0){if(tools.length()>=24)throw new IOException("Workspace tool limit reached.");tools.put(activity.json());}else tools.put(index,activity.json());save(next);
    }
    synchronized void checkpointUsage(String chatId,JSONObject report)throws Exception {
        if(!active.contains(chatId))throw new IOException("Phone chat request is no longer active.");
        JSONObject next=copy(),chat=require(chats(next),chatId,"Phone chat not found.");JSONArray rows=chat.getJSONArray("messages");JSONObject row=rows.getJSONObject(rows.length()-1);
        if(!"pending".equals(row.optString("status")))throw new IOException("Phone chat request is no longer pending.");
        JSONArray usage=row.optJSONArray("usage");if(usage==null){usage=new JSONArray();row.put("usage",usage);}if(usage.length()>=8)throw new IOException("Usage report limit reached.");
        usage.put(report);save(next);
    }
    synchronized void release(String chatId){active.remove(chatId);}
}
