package su.accordcode.work;

import java.util.Map;

/** Read-only startup compatibility. Never replace or clear user data because a stored type is unexpected. */
final class StartupPrefs {
    private static final long DAY=86400000L;
    static String string(Map<String,?> values,String name,String fallback){
        Object value=values==null?null:values.get(name);
        return value instanceof String?(String)value:fallback;
    }
    static boolean bool(Map<String,?> values,String name,boolean fallback){
        Object value=values==null?null:values.get(name);
        return value instanceof Boolean?(Boolean)value:fallback;
    }
    static String theme(Map<String,?> values){
        String value=string(values,"android_theme","system");
        return "light".equals(value)||"dark".equals(value)?value:"system";
    }
    static boolean safeMode(Map<String,?> values){return bool(values,"startup_compatibility_ui",false);}
    static boolean updateDue(Map<String,?> values,long now){
        if(!bool(values,"daily_update_check",true)||now<=0)return false;
        Object value=values==null?null:values.get("last_update_check_ms");
        long last=value instanceof Long?(Long)value:value instanceof Integer?((Integer)value).longValue():0L;
        return last<=0||last>now||now-last>=DAY;
    }
}
