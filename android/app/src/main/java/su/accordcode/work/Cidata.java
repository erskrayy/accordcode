package su.accordcode.work;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.*;

/** Small FAT16 NoCloud seed writer. No host filesystems or external programs required. */
final class Cidata {
    static final int SECTOR=512, SPC=16, FAT_SECTORS=128, ROOT_ENTRIES=512;
    static final int ROOT=1+2*FAT_SECTORS, DATA=ROOT+ROOT_ENTRIES*32/SECTOR;
    static final int SECTORS=524288; // 256 MiB sparse volume, 8 KiB clusters
    static void put16(byte[] b,int off,int n){b[off]=(byte)n;b[off+1]=(byte)(n>>8);}
    static void put32(byte[] b,int off,long n){put16(b,off,(int)n);put16(b,off+2,(int)(n>>16));}
    static void ascii(byte[] b,int off,String s){byte[] x=s.getBytes(StandardCharsets.US_ASCII);System.arraycopy(x,0,b,off,x.length);}
    static void create(File out,Map<String,File> sources) throws IOException {create(out,sources,(a,b)->{});}
    static void create(File out,Map<String,File> sources,RuntimeFiles.Progress progress) throws IOException {
        long total=0,done=0;for(File f:sources.values())total+=f.length();
        byte[] boot=new byte[SECTOR], fat=new byte[FAT_SECTORS*SECTOR], root=new byte[ROOT_ENTRIES*32];
        boot[0]=(byte)0xeb;boot[1]=0x3c;boot[2]=(byte)0x90;ascii(boot,3,"MSDOS5.0");
        put16(boot,11,SECTOR);boot[13]=SPC;put16(boot,14,1);boot[16]=2;put16(boot,17,ROOT_ENTRIES);
        boot[21]=(byte)0xf8;put16(boot,22,FAT_SECTORS);put16(boot,24,32);put16(boot,26,64);put32(boot,32,SECTORS);
        boot[36]=(byte)0x80;boot[38]=0x29;put32(boot,39,0x41434344);ascii(boot,43,"CIDATA     ");ascii(boot,54,"FAT16   ");
        boot[510]=0x55;boot[511]=(byte)0xaa;put16(fat,0,0xfff8);put16(fat,2,0xffff);
        ascii(root,0,"CIDATA     ");root[11]=8;
        int entry=1,cluster=2,index=0;
        try(RandomAccessFile disk=new RandomAccessFile(out,"rw")){
            disk.setLength(0);disk.setLength((long)SECTORS*SECTOR);
            disk.seek(0);disk.write(boot);
            for(Map.Entry<String,File> source:sources.entrySet()){
                String name=source.getKey();File input=source.getValue();
                if(!name.matches("[a-zA-Z0-9._-]{1,64}")||!input.isFile())throw new IOException("Invalid seed file");
                long length=input.length();
                int count=(int)((length+SECTOR*SPC-1)/(SECTOR*SPC));
                if(length>SECTORS*(long)SECTOR||cluster+count>=FAT_SECTORS*SECTOR/2||
                    DATA+(cluster+count-2)*SPC>SECTORS)throw new IOException("Linux bootstrap seed is too large.");
                String shortName=String.format(Locale.ROOT,"AC%06d   ",++index);byte[] alias=shortName.getBytes(StandardCharsets.US_ASCII);
                int checksum=0;for(byte c:alias) checksum=(((checksum&1)<<7)+(checksum>>1)+(c&255))&255;
                int lfn=(name.length()+12)/13;
                if(entry+lfn+1>=ROOT_ENTRIES)throw new IOException("Too many seed files");
                int[] offsets={1,3,5,7,9,14,16,18,20,22,24,28,30};
                for(int part=lfn;part>0;part--){
                    int pos=entry++*32;root[pos]=(byte)(part|(part==lfn?0x40:0));root[pos+11]=15;root[pos+13]=(byte)checksum;
                    for(int i=0;i<13;i++){int at=(part-1)*13+i;put16(root,pos+offsets[i],at<name.length()?name.charAt(at):at==name.length()?0:0xffff);}
                }
                int pos=entry++*32;System.arraycopy(alias,0,root,pos,11);root[pos+11]=0x20;
                put16(root,pos+26,count==0?0:cluster);put32(root,pos+28,length);
                for(int i=0;i<count;i++)put16(fat,(cluster+i)*2,i==count-1?0xffff:cluster+i+1);
                disk.seek((long)(DATA+(cluster-2)*SPC)*SECTOR);
                try(InputStream in=new FileInputStream(input)){byte[] b=new byte[32768];for(int n;(n=in.read(b))!=-1;){disk.write(b,0,n);done+=n;progress.report(done,total);}}
                cluster+=count;
            }
            disk.seek(SECTOR);disk.write(fat);disk.write(fat);disk.write(root);disk.getFD().sync();
        }
    }
}
