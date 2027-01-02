package su.accordcode.work;

/** Monotonic, deterministic limits; never reset by repeated text or progress
 * heartbeats. Keep the disk and cache after every timeout. */
final class LinuxBootBudget {
    static final long MINUTE=60_000L;
    static final long SETUP_TOTAL=35*MINUTE, START_TOTAL=12*MINUTE;
    static final long SETUP_GUEST=20*MINUTE, START_GUEST=8*MINUTE;
    static final long GUEST_SILENCE=4*MINUTE, PACKAGE_SILENCE=6*MINUTE;
    static long silence(String phase){return "installing-packages".equals(phase)?PACKAGE_SILENCE:GUEST_SILENCE;}
    static long total(boolean setup){return setup?SETUP_TOTAL:START_TOTAL;}
    static long guest(boolean setup){return setup?SETUP_GUEST:START_GUEST;}
    static long stage(LinuxFailure.Stage stage){
        switch(stage){
            case RECOVER: return 90_000;
            case DOWNLOAD_IMAGE: case DOWNLOAD_PACKAGES: return 15*MINUTE;
            case VERIFY_SEED: case BUILD_SEED: return 6*MINUTE;
            case COPY_DISK: return 5*MINUTE;
            case START_QEMU: case CONNECT_BOOTSTRAP: return 90_000;
            case WAIT_GUEST: return SETUP_GUEST;
            case SEND_CREDENTIALS: case WAIT_ENGINE: return 3*MINUTE;
            case HEALTH: return 2*MINUTE;
            case STORAGE: return 4*MINUTE;
            default:return Long.MAX_VALUE;
        }
    }
    static boolean expired(long now,long started,long limit){return now-started>=limit;}
    static final class Progress {
        private String phase="";
        private int progress=-1;
        private long changed;
        private final java.util.Map<String,Integer> highest=new java.util.HashMap<>();
        Progress(long now){changed=now;}
        /** A new valid phase or strictly increasing progress is actual evidence. */
        boolean observe(String name,int amount,long now){
            if(!phase.equals(name)){
                phase=name;progress=amount;
                Integer old=highest.get(name);
                if(old!=null && amount<=old)return false;
                highest.put(name,amount);changed=now;return true;
            }
            if(amount<=progress)return false;
            progress=amount;
            Integer old=highest.get(name);
            if(old!=null&&amount<=old)return false;
            highest.put(name,amount);changed=now;return true;
        }
        long last(){return changed;}
    }
}
