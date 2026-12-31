package su.accordcode.work;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.*;

public final class RuntimeTest {
    static int tests;
    static void ok(boolean value){tests++;if(!value)throw new AssertionError("check "+tests);}
    static void reject(String manifest,String filename)throws Exception{
        try{RuntimeFiles.checksum(manifest,filename,64);throw new AssertionError("checksum accepted");}
        catch(IOException e){tests++;}
    }
    static void tarEntry(OutputStream out,String name,byte[] data,char type)throws Exception{
        byte[] header=new byte[512];Cidata.ascii(header,0,name);Cidata.ascii(header,124,String.format("%011o",data.length));header[156]=(byte)type;
        out.write(header);out.write(data);out.write(new byte[(512-data.length%512)%512]);
    }
    static void mainTest(File dir)throws Exception{
        String hash=String.join("",Collections.nCopies(64,"a"));
        ok(RuntimeFiles.checksum(hash+"  engine.tar.gz\n","engine.tar.gz",64).equals(hash));
        ok(RuntimeFiles.checksum(hash+" *engine.tar.gz\n","engine.tar.gz",64).equals(hash));
        reject(hash+"  wrong.tar.gz","engine.tar.gz");reject(hash+"  engine.tar.gz\n"+hash+"  engine.tar.gz","engine.tar.gz");
        reject(hash.toUpperCase(Locale.ROOT)+"  engine.tar.gz","engine.tar.gz");
        try{RuntimeFiles.connect("http://127.0.0.1");throw new AssertionError("HTTP accepted");}catch(IOException e){tests++;}
        File archive=new File(dir,"test.tar.gz"), binary=new File(dir,"binary");
        try(OutputStream out=new GZIPOutputStream(new FileOutputStream(archive))){
            tarEntry(out,"linux-runtime/",new byte[0],'5');tarEntry(out,"linux-runtime/accordcode-linux-aarch64",new byte[]{1,2,3},'0');out.write(new byte[1024]);
        }
        RuntimeFiles.extractEngine(archive,binary);ok(Arrays.equals(Files.readAllBytes(binary.toPath()),new byte[]{1,2,3}));
        try(OutputStream out=new GZIPOutputStream(new FileOutputStream(archive))){
            tarEntry(out,"linux-runtime/accordcode-linux-aarch64",new byte[]{9},'2');out.write(new byte[1024]);
        }
        try{RuntimeFiles.extractEngine(archive,binary);throw new AssertionError("symlink extracted");}catch(IOException e){tests++;}
        ok(Arrays.equals(Files.readAllBytes(binary.toPath()),new byte[]{1,2,3}));
        LinkedHashMap<String,File> files=new LinkedHashMap<>();files.put("accordcode-linux-aarch64",binary);
        File fat=new File(dir,"seed.img");Cidata.create(fat,files);
        try(RandomAccessFile in=new RandomAccessFile(fat,"r")){in.seek(43);byte[] name=new byte[11];in.readFully(name);ok(new String(name,"US-ASCII").equals("CIDATA     "));
            in.seek(Cidata.ROOT*512L+32);ok(in.readUnsignedByte()==0x42);in.seek(Cidata.DATA*512L);ok(in.read()==1&&in.read()==2&&in.read()==3);}
        files.put("../evil",binary);try{Cidata.create(fat,files);throw new AssertionError("bad filename");}catch(IOException e){tests++;}
        System.out.println("EMBEDDED_RUNTIME_TEST_OK "+tests);
    }
    public static void main(String[] args)throws Exception{
        if(args.length>=3&&args[0].equals("seed")){
            LinkedHashMap<String,File> files=new LinkedHashMap<>();for(int i=2;i<args.length;i++){File f=new File(args[i]);files.put(f.getName(),f);}Cidata.create(new File(args[1]),files);
        }else mainTest(new File(args[0]));
    }
}
