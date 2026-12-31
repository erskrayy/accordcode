package su.accordcode.work;

import java.util.HashMap;
import java.util.Map;

public final class LinuxServicePolicyTest {
    private static int passed;
    private static void ok(boolean value,String message){
        if(!value)throw new AssertionError(message);passed++;
    }
    public static void main(String[] args){
        Map<String,Object> prefs=new HashMap<>();
        ok(!LinuxServicePolicy.askForNotifications(32,false,prefs),"pre-33 should not request runtime notification permission");
        ok(!LinuxServicePolicy.askForNotifications(35,true,prefs),"already granted");
        ok(LinuxServicePolicy.askForNotifications(33,false,prefs),"new install prompts after requested Linux start");
        prefs.put("linux_notification_prompted",true);
        ok(!LinuxServicePolicy.askForNotifications(34,false,prefs),"declined permission does not force prompt again");
        prefs.put("linux_notification_prompted","true");
        ok(LinuxServicePolicy.askForNotifications(34,false,prefs),"obsolete preference type must not crash");
        ok(prefs.get("linux_notification_prompted").equals("true"),"read must not mutate old preference");
        ok(LinuxServicePolicy.deferStart(false,false,false),"permission result before resume defers foreground service");
        ok(!LinuxServicePolicy.deferStart(true,false,false),"foreground activity may start service");
        ok(!LinuxServicePolicy.deferStart(false,true,false),"finishing activity does not queue startup");
        ok(!LinuxServicePolicy.deferStart(false,false,true),"destroyed activity does not queue startup");
        int[] launches={0};
        if(LinuxServicePolicy.promote(()->{}))launches[0]++;
        if(LinuxServicePolicy.promote(()->{throw new SecurityException();}))launches[0]++;
        if(LinuxServicePolicy.promote(()->{throw new IllegalStateException();}))launches[0]++;
        if(LinuxServicePolicy.promote(()->{throw new NoClassDefFoundError();}))launches[0]++;
        ok(launches[0]==1,"only successful mandatory foreground promotion can start VM");
        LinuxServicePolicy.optionalNotification(()->{throw new SecurityException();});
        LinuxServicePolicy.optionalNotification(()->{throw new NullPointerException();});
        LinuxServicePolicy.optionalNotification(()->{throw new NoSuchMethodError();});
        LinuxServicePolicy.optionalNotification(()->launches[0]++);
        ok(launches[0]==2,"optional notification failures must not stop subsequent status handling");
        System.out.println("LINUX_SERVICE_POLICY_TEST_OK "+passed);
    }
}
