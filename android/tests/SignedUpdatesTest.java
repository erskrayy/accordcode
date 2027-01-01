package su.accordcode.work;

import java.nio.file.Files;
import java.nio.file.Paths;
import java.nio.charset.StandardCharsets;
import java.security.Signature;
import java.security.KeyFactory;
import java.security.spec.PKCS8EncodedKeySpec;

/** Uses only a temporary private key supplied by the test harness. */
public final class SignedUpdatesTest {
    private static byte[] sign(String body,byte[] key)throws Exception{
        Signature rsa=Signature.getInstance("SHA256withRSA");
        rsa.initSign(KeyFactory.getInstance("RSA").generatePrivate(new PKCS8EncodedKeySpec(key)));
        rsa.update(body.getBytes(StandardCharsets.US_ASCII));
        return rsa.sign();
    }
    private static void test(boolean success,String payload,byte[] signature,String pkg,String cert,long now,long installed)throws Exception{
        Updates.Release r=new Updates.Release("v0.0.1","AccordCode-Android-0.0.1.apk","","","sha256:"+String.format("%064d",1),ReleaseVersion.parse("0.0.1"));
        r.size=123;
        try{
            Updates.authenticate(r,payload.getBytes(StandardCharsets.US_ASCII),signature,pkg,cert,installed,"0.0.1",now);
        }catch(Exception e){
            if(success)throw e;
            return;
        }
        if(!success||r.code!=10011)throw new AssertionError("Unexpected Android result");
    }
    public static void main(String[] args)throws Exception{
        byte[] key=Files.readAllBytes(Paths.get(args[0]));
        String cert=String.format("%064d",2),pkg="su.accordcode.agent";
        String raw="AccordCode-Android-v1\n"+pkg+"\n"+cert+"\nv0.0.1\nAccordCode-Android-0.0.1.apk\n10011\n123\n"+
             String.format("%064d",1)+"\n"+String.format("%040d",3)+"\n10021\n1000000000\n1000001000\n";
        byte[] sig=sign(raw,key);
        test(true,raw,sig,pkg,cert,1000000001,10010);
        test(false,raw+" ",sig,pkg,cert,1000000001,10010);
        test(false,raw,sig,pkg+".harnessqa",cert,1000000001,10010);
        test(false,raw,sig,pkg,String.format("%064d",3),1000000001,10010);
        test(false,raw,sig,pkg,cert,1000001000,10010);
        test(false,raw,sig,pkg,cert,1000000001,10012);
        for(String bad:new String[]{raw.replace("123","124"),raw.replace("v0.0.1","v0.0.2"),
            raw.replace("10021","10020"),raw.replace("apk","zip"),raw+"duplicate\n"}){
            test(false,bad,sign(bad,key),pkg,cert,1000000001,10010);
        }
        sig[50]^=1;
        test(false,raw,sig,pkg,cert,1000000001,10010);
        System.out.println("SIGNED_ANDROID_TESTS_OK 12");
    }
}
