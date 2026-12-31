package su.accordcode.work;

import java.util.Arrays;

/** Optional manual guest RAM. Keep the existing Automatic behavior; never
 * increase guest memory by default or silently allocate more than the user chose. */
final class VmMemoryPolicy {
    private static final long MIB=1024L*1024;
    private static final int[] MANUAL={768,1024,1536,2048,3072,4096,4608,5120,6144};
    static int automatic(long total){return total>=6L*1024*MIB?1536:total>=3L*1024*MIB?1024:768;}
    static int maximumSafe(long total,long available,long lowThreshold){
        if(total<=0||available<=0||lowThreshold<0)return 0;
        // Reserve Android's own low-memory floor plus headroom for QEMU and the
        // native UI. Also cap guest RAM to 60% total and 6GiB on large devices.
        long reserve=Math.max(1024*MIB,Math.min(total,lowThreshold)+512*MIB);
        long cap=Math.max(0,Math.min(Math.min((total/5)*3,available-reserve),6144*MIB));
        int best=0;for(int n:MANUAL)if(n*MIB<=cap)best=n;
        return best;
    }
    /** Auto must obey the same live Android RAM limit as a manual choice. */
    static int selected(int requested,long total,int cap){
        if(requested==0){int want=automatic(total),best=0;for(int n:MANUAL)if(n<=want&&n<=cap)best=n;return best;}
        return validChoice(requested,cap)?requested:0;
    }
    static int[] choices(int cap){int count=1;for(int n:MANUAL)if(n<=cap)count++;int[] out=new int[count];int i=1;for(int n:MANUAL)if(n<=cap)out[i++]=n;return out;}
    static boolean validChoice(int value,int cap){return value==0||Arrays.stream(MANUAL).anyMatch(n->n==value&&n<=cap);}
}
