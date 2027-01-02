package su.accordcode.work;

import java.util.Map;

/** Standard Android lifecycle rules independent of manufacturer or skin. */
final class LinuxServicePolicy {
    static final String FOREGROUND_REFUSED =
            "Android refused Linux background startup. Reopen AccordCode and try again. Existing files are preserved.";

    static boolean askForNotifications(int api,boolean permissionGranted,Map<String,?> prefs){
        return api>=33&&!permissionGranted&&!StartupPrefs.bool(prefs,"linux_notification_prompted",false);
    }

    /** A foreground service must be promoted before it starts a VM worker. */
    static boolean promote(Runnable foreground){
        try{foreground.run();return true;}
        catch(RuntimeException|LinkageError failure){return false;}
    }

    /** Notification updates are cosmetic: a denied or missing channel must not kill the running VM. */
    static void optionalNotification(Runnable action){
        try{action.run();}
        catch(RuntimeException|LinkageError ignored){}
    }

    static boolean defaultAutoStart(boolean authenticated,Map<String,?> prefs){
        // Successful explicit installation is pre-existing authorization to
        // resume Linux when starting this app, unless the user opted out.
        return StartupPrefs.bool(prefs,"auto-start",authenticated);
    }
    static boolean canAutoStart(boolean installed,boolean authenticated,boolean authorized,boolean active,boolean failure){
        return installed&&authenticated&&authorized&&!active&&!failure;
    }

    static boolean deferStart(boolean foreground,boolean finishing,boolean destroyed){
        return !foreground&&!finishing&&!destroyed;
    }
}
