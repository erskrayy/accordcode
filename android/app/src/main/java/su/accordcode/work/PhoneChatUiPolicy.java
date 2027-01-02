package su.accordcode.work;

import java.nio.charset.StandardCharsets;

/** Platform-free UI guards; the repository still enforces its independent limits. */
final class PhoneChatUiPolicy {
    private PhoneChatUiPolicy(){}
    static boolean acceptsNavigation(boolean visible,int epoch,int requestedEpoch){return visible&&epoch==requestedEpoch;}
    static boolean canChangeExecution(String sending,boolean operation){return sending==null&&!operation;}
    static boolean approvalAllowed(boolean foreground,boolean visible,String selected,String running,String request,boolean cancelled){
        return foreground&&visible&&!cancelled&&request!=null&&request.equals(selected)&&request.equals(running);
    }
    static boolean acceptsAuthCallback(boolean destroyed,int epoch,int expected){return !destroyed&&epoch==expected;}
    /** A provider count is shown only when the provider supplied that exact field. */
    static String reportedUsage(Long input,Long output,Long total,Long reasoning,Long cacheRead,Long cacheWrite){
        java.util.ArrayList<String> fields=new java.util.ArrayList<>();
        if(input!=null)fields.add("Input "+input);
        if(output!=null)fields.add("Output "+output);
        if(total!=null)fields.add("Total "+total);
        if(reasoning!=null)fields.add("Reasoning "+reasoning);
        if(cacheRead!=null)fields.add("Cache read "+cacheRead);
        if(cacheWrite!=null)fields.add("Cache write "+cacheWrite);
        return String.join(" · ",fields);
    }
    static boolean running(String chat,String sending){return chat!=null&&chat.equals(sending);}
    static boolean canSend(String chat,String sending,boolean profile,String draft,int maxBytes){
        return chat!=null&&sending==null&&profile&&draft!=null&&!draft.trim().isEmpty()&&fits(draft,maxBytes);
    }
    static boolean fits(String text,int maxBytes){return text!=null&&text.getBytes(StandardCharsets.UTF_8).length<=maxBytes;}
    static String attach(String draft,String content,int maxBytes){
        if(draft==null||content==null||content.indexOf('\0')>=0)return null;
        String combined=draft+"\n\nAttachment:\n"+content;
        return fits(combined,maxBytes)?combined:null;
    }
}
