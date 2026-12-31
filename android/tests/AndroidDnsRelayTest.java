package su.accordcode.work;
public final class AndroidDnsRelayTest {
    static int checks;
    static void ok(boolean b){if(!b)throw new AssertionError("DNS check "+checks);checks++;}
    public static void main(String[] args){
        byte[] q={1,2,1,0,0,1,0,0,0,0,0,0,4,'t','e','s','t',0,0,1,0,1};
        ok(DnsRelayPolicy.validQuery(q));
        byte[] r=q.clone();r[2]=(byte)0x80;ok(!DnsRelayPolicy.validQuery(r));
        r=q.clone();r[5]=2;ok(!DnsRelayPolicy.validQuery(r));
        r=q.clone();r[12]=(byte)0xc0;ok(!DnsRelayPolicy.validQuery(r));
        r=q.clone();r[21]=3;ok(!DnsRelayPolicy.validQuery(r));
        ok(!DnsRelayPolicy.validQuery(new byte[4097]));
        ok(!DnsRelayPolicy.validQuery(new byte[10]));
        ok(!DnsRelayPolicy.validQuery(java.util.Arrays.copyOf(q,18)));
        r=q.clone();r[7]=1;ok(!DnsRelayPolicy.validQuery(r));
        r=q.clone();r[9]=1;ok(!DnsRelayPolicy.validQuery(r));
        r=java.util.Arrays.copyOf(q,q.length+11);r[11]=1;
        r[q.length]=0;r[q.length+2]=41; // EDNS additional section
        ok(DnsRelayPolicy.validQuery(r));
        byte[] reply=DnsRelayPolicy.temporaryFailure(r);
        ok(reply.length==q.length&&reply[0]==q[0]&&reply[1]==q[1]);
        ok((reply[2]&255)==0x81&&(reply[3]&255)==0x82);
        ok(reply[5]==1&&reply[11]==0&&reply[21]==1);
        ok(DnsRelayPolicy.temporaryFailure(new byte[4])==null);
        System.out.println("ANDROID_DNS_RELAY_TEST_OK "+checks);
    }
}
