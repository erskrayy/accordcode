package su.accordcode.work;

import java.util.Arrays;

/** Bounded DNS request and transient failure response, independent of Android. */
final class DnsRelayPolicy {
    static final int MAX_PACKET=4096;
    private DnsRelayPolicy(){}
    private static int questionEnd(byte[] b){
        if(b==null||b.length<17||b.length>MAX_PACKET||(b[2]&0xf8)!=0||
                b[4]!=0||b[5]!=1||b[6]!=0||b[7]!=0||b[8]!=0||b[9]!=0)return -1;
        int pos=12,wireLength=0;
        while(pos<b.length){
            int n=b[pos++]&255;
            if(n==0)return pos+4<=b.length && b[pos+2]==0 && b[pos+3]==1?pos+4:-1;
            if(n>63||pos+n>b.length||wireLength+n+1>253)return -1;
            pos+=n;wireLength+=n+1;
        }
        return -1;
    }
    static boolean validQuery(byte[] b){return questionEnd(b)>0;}
    /** SERVFAIL, never fake NXDOMAIN. Preserve question/ID; discard all extras. */
    static byte[] temporaryFailure(byte[] query){
        int end=questionEnd(query);if(end<0)return null;
        byte[] response=Arrays.copyOf(query,end);
        response[2]=(byte)(0x80|(query[2]&1)); // response, copied recursion-desired
        response[3]=(byte)(0x82|(query[3]&0x10)); // recursion-available, CD, SERVFAIL
        for(int i=6;i<12;i++)response[i]=0;
        return response;
    }
}
