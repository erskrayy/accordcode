package su.accordcode.work;
import java.util.HashMap;
import java.util.Map;
public final class StartupPrefsTest {
    public static void main(String[] args){
        Map<String,Object> legacy=new HashMap<>();legacy.put("entries","[{\"id\":\"embedded-linux\"}]");
        expect(StartupPrefs.theme(legacy).equals("system"));expect(!StartupPrefs.safeMode(legacy));expect(StartupPrefs.updateDue(legacy,100000000L));
        expect(StartupPrefs.string(legacy,"entries","").contains("embedded-linux"));
        legacy.put("android_theme",123);legacy.put("last_update_check_ms","old");legacy.put("daily_update_check","old");
        expect(StartupPrefs.theme(legacy).equals("system"));expect(StartupPrefs.updateDue(legacy,100000000L));
        expect(legacy.get("android_theme").equals(123));expect(legacy.get("last_update_check_ms").equals("old"));
        legacy.put("android_theme","dark");legacy.put("daily_update_check",true);legacy.put("last_update_check_ms",99999999L);expect(StartupPrefs.theme(legacy).equals("dark"));expect(!StartupPrefs.updateDue(legacy,100000000L));
        legacy.put("android_theme","light");legacy.put("startup_compatibility_ui",true);expect(StartupPrefs.theme(legacy).equals("light"));expect(StartupPrefs.safeMode(legacy));
        legacy.put("daily_update_check",false);expect(!StartupPrefs.updateDue(legacy,Long.MAX_VALUE));
        legacy.put("daily_update_check",true);legacy.put("last_update_check_ms",Long.MAX_VALUE);expect(StartupPrefs.updateDue(legacy,100000000L));
        expect(StartupPrefs.string(null,"entries","[]").equals("[]"));
        System.out.println("StartupPrefsTest: 15 assertions passed; obsolete preference types left unchanged.");
    }
    private static void expect(boolean value){if(!value)throw new AssertionError();}
}
