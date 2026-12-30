package su.accordcode.work;

/** Fixed client/action allowlist and bounded server-issued identifiers. */
final class HarnessPolicy {
    static String client(String value){
        if("codex".equals(value)||"claude".equals(value)||"opencode".equals(value))return value;
        throw new IllegalArgumentException("Unknown harness");
    }
    static String name(String value){
        switch(client(value)){case "codex":return "Codex";case "claude":return "Claude Code";default:return "OpenCode";}
    }
    static String action(String value){
        if("login".equals(value)||"run".equals(value))return value;
        throw new IllegalArgumentException("Unknown terminal action");
    }
    static String installAction(String value){
        if("install".equals(value)||"update".equals(value))return value;
        throw new IllegalArgumentException("Unknown install action");
    }
    static String id(String value){
        if(value!=null&&value.matches("[A-Za-z0-9_-]{1,128}"))return value;
        throw new IllegalArgumentException("Invalid harness session ID");
    }
    static int rows(int n){return Math.max(2,Math.min(n,200));}
    static int columns(int n){return Math.max(2,Math.min(n,300));}
    static boolean base64(String value){
        if(value==null||value.isEmpty()||value.length()>43692||value.length()%4!=0||!value.matches("[A-Za-z0-9+/]+={0,2}"))return false;
        try{return java.util.Base64.getDecoder().decode(value).length<=32768;}catch(IllegalArgumentException ignored){return false;}
    }
}
