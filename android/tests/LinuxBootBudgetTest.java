package su.accordcode.work;
public final class LinuxBootBudgetTest {
    private static int n;
    private static void ok(boolean v,String m){if(!v)throw new AssertionError(m);n++;}
    public static void main(String[] args){
        long m=LinuxBootBudget.MINUTE;
        ok(LinuxBootBudget.total(true)==35*m,"initial setup deadline");
        ok(LinuxBootBudget.total(false)==12*m,"installed startup deadline");
        ok(LinuxBootBudget.guest(false)==8*m,"installed guest deadline");
        ok(LinuxBootBudget.guest(true)==20*m,"first guest budget");
        ok(LinuxBootBudget.silence("installing-packages")==6*m,"dpkg silent configure allowance");
        ok(LinuxBootBudget.silence("boot")==4*m,"normal guest silence");
        ok(LinuxBootBudget.stage(LinuxFailure.Stage.HEALTH)==2*m,"health deadline");
        ok(LinuxBootBudget.stage(LinuxFailure.Stage.DOWNLOAD_IMAGE)==15*m,"download deadline");
        ok(!LinuxBootBudget.expired(1000+8*m-1,1000,8*m),"monotonic offset");
        ok(LinuxBootBudget.expired(1000+8*m,1000,8*m),"exact deadline");
        LinuxBootBudget.Progress p=new LinuxBootBudget.Progress(0);
        ok(p.observe("boot",-1,1000),"real first phase");
        ok(!p.observe("boot",-1,4000)&&p.last()==1000,"heartbeat doesn't reset idle timer");
        ok(p.observe("packages",20,5000),"real progress");
        ok(!p.observe("packages",20,6000)&&!p.observe("packages",19,7000),"duplicates and regression");
        ok(p.observe("packages",21,8000)&&p.last()==8000,"advance resets timer");
        ok(p.observe("engine",-1,9000),"new phase");
        ok(!p.observe("packages",20,10000)&&p.last()==9000,"old phase cannot bypass timeout");
        ok(!p.observe("engine",-1,11000),"cycling phases cannot bypass timeout");
        ok(LinuxServicePolicy.defaultAutoStart(true,java.util.Collections.emptyMap()),"installed authenticated default resumes");
        ok(!LinuxServicePolicy.defaultAutoStart(false,java.util.Collections.emptyMap()),"fresh install default off");
        ok(!LinuxServicePolicy.defaultAutoStart(true,java.util.Collections.singletonMap("auto-start",false)),"explicit opt-out honored");
        ok(LinuxServicePolicy.canAutoStart(true,true,true,false,false),"authorized installed autostart");
        ok(!LinuxServicePolicy.canAutoStart(false,true,true,false,false),"fresh install never autostarts");
        ok(!LinuxServicePolicy.canAutoStart(true,false,true,false,false),"unverified disk never autostarts");
        ok(!LinuxServicePolicy.canAutoStart(true,true,false,false,false),"opt-in required");
        ok(!LinuxServicePolicy.canAutoStart(true,true,true,true,false),"existing worker never duplicated");
        ok(!LinuxServicePolicy.canAutoStart(true,true,true,false,true),"failure requires retry");
        System.out.println("LINUX_BOOT_BUDGET_TEST_OK "+n);
    }
}
