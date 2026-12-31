package su.accordcode.work;
import java.io.*;
import java.nio.charset.StandardCharsets;
public final class PreparedImageTest {
    interface Check {void run() throws Exception;}
    static int n;
    static void ok(boolean b){if(!b)throw new AssertionError();n++;}
    static void reject(Check c)throws Exception{try{c.run();throw new AssertionError("accepted");}catch(IOException expected){n++;}}
    static PreparedImage read(String text,String base,String engine,long max)throws IOException{
        return PreparedImage.parse(new ByteArrayInputStream(text.getBytes(StandardCharsets.US_ASCII)),base,engine,max);
    }
    public static void main(String[] a)throws Exception{
        String base="a".repeat(128),engine="b".repeat(64),hash="c".repeat(128);
        String valid="version=1\nbase="+base+"\nengine="+engine+"\nsha512="+hash+"\nsize=1000\n";
        PreparedImage p=read(valid,base,engine,2000);ok(p.size==1000&&p.sha512.equals(hash));
        reject(()->read(valid,"d".repeat(128),engine,2000));
        reject(()->read(valid,base,"d".repeat(64),2000));
        reject(()->read(valid,base,engine,999));
        reject(()->read(valid.replace("1000","0"),base,engine,2000));
        reject(()->read(valid+"extra=no\n",base,engine,2000));
        reject(()->read(valid.replace(hash,"bad"),base,engine,2000));
        reject(()->read("x".repeat(2049),base,engine,2000));
        System.out.println("PREPARED_IMAGE_TEST_OK "+n);
    }
}
