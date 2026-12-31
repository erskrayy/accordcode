package su.accordcode.work;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.*;

/** Reads only our exact signed-app CIDATA FAT16 layout, not an arbitrary filesystem.
 * Strict bounds, root long names, FAT redundancy and cluster-chain validation. */
final class SeedReader {
    static int u16(byte[] b,int i){return (b[i]&255)|((b[i+1]&255)<<8);}
    static long u32(byte[] b,int i){return u16(b,i)|((long)u16(b,i+2)<<16);}
    static final int[] LFN={1,3,5,7,9,14,16,18,20,22,24,28,30};
    private static IOException invalid(){return new IOException("Linux failed: existing seed is invalid; original disk and seed preserved.");}
    static void extract(File source,Map<String,File> requested,Map<String,Long> limits,RuntimeFiles.Progress progress)throws IOException{
        extract(source,requested,limits,Collections.emptyMap(),progress);
    }
    /** An installed prior release may lack the entire new signed-asset group.
     * Partial groups, unknown files and excess sizes are still rejected. */
    static void extract(File source,Map<String,File> requested,Map<String,Long> required,Map<String,Long> optional,RuntimeFiles.Progress progress)throws IOException{
        extract(source,requested,required,Collections.singletonList(optional),progress);
    }
    /** Independent optional groups preserve all-or-none validation for each
     * generation of signed guest assets, including older harness-only seeds. */
    static void extract(File source,Map<String,File> requested,Map<String,Long> required,List<Map<String,Long>> groups,RuntimeFiles.Progress progress)throws IOException{
        Map<String,Long> limits=new LinkedHashMap<>(required);
        for(Map<String,Long> group:groups)for(Map.Entry<String,Long> e:group.entrySet())if(limits.put(e.getKey(),e.getValue())!=null)throw invalid();
        try(RandomAccessFile disk=new RandomAccessFile(source,"r")){
            byte[] boot=new byte[Cidata.SECTOR];disk.readFully(boot);
            if(disk.length()!=(long)Cidata.SECTORS*Cidata.SECTOR||u16(boot,11)!=Cidata.SECTOR||(boot[13]&255)!=Cidata.SPC||
                u16(boot,14)!=1||boot[16]!=2||u16(boot,17)!=Cidata.ROOT_ENTRIES||u16(boot,22)!=Cidata.FAT_SECTORS||u32(boot,32)!=Cidata.SECTORS||
                !new String(boot,43,11,StandardCharsets.US_ASCII).equals("CIDATA     ")||boot[510]!=0x55||(boot[511]&255)!=0xaa)throw invalid();
            byte[] fat=new byte[Cidata.FAT_SECTORS*Cidata.SECTOR], other=new byte[fat.length],root=new byte[Cidata.ROOT_ENTRIES*32];
            disk.readFully(fat);disk.readFully(other);disk.readFully(root);
            if(!Arrays.equals(fat,other))throw invalid();
            BitSet used=new BitSet();Set<String> seen=new HashSet<>();
            char[] name=null;int parts=0,check=-1;
            for(int off=0;off<root.length;off+=32){
                int first=root[off]&255,attr=root[off+11]&255;
                if(first==0)break;
                if(first==0xe5)throw invalid();
                if(attr==8){if(off!=0||!new String(root,off,11,StandardCharsets.US_ASCII).equals("CIDATA     "))throw invalid();continue;}
                if(attr==15){
                    int ordinal=first&0x1f;
                    if((first&0x40)!=0){if(name!=null||ordinal<1||ordinal>5)throw invalid();name=new char[ordinal*13];parts=ordinal;check=root[off+13]&255;}
                    if(name==null||ordinal!=parts||root[off+12]!=0||u16(root,off+26)!=0||(root[off+13]&255)!=check)throw invalid();
                    for(int i=0;i<13;i++)name[(ordinal-1)*13+i]=(char)u16(root,off+LFN[i]);parts--;continue;
                }
                if(attr!=0x20||name==null||parts!=0)throw invalid();
                int actual=0;for(int i=0;i<11;i++)actual=(((actual&1)<<7)+(actual>>1)+(root[off+i]&255))&255;
                if(actual!=check)throw invalid();
                StringBuilder n=new StringBuilder();boolean ended=false;
                for(char c:name){
                    if(c==0){ended=true;continue;}if(c==0xffff){if(!ended)throw invalid();continue;}
                    if(ended)throw invalid();n.append(c);
                }
                String filename=n.toString();name=null;
                if(!filename.matches("[a-zA-Z0-9._-]{1,64}")||!seen.add(filename)||!limits.containsKey(filename))throw invalid();
                long size=u32(root,off+28);int cluster=u16(root,off+26);if(size>limits.get(filename))throw invalid();
                File dst=requested.get(filename);long left=size,done=0;
                if(size==0){if(cluster!=0)throw invalid();if(dst!=null)try(FileOutputStream out=new FileOutputStream(dst)){out.getFD().sync();}continue;}
                try(FileOutputStream out=dst==null?null:new FileOutputStream(dst)){
                    byte[] buffer=new byte[Cidata.SECTOR*Cidata.SPC];
                    while(left>0){
                        if(cluster<2||cluster>=fat.length/2||used.get(cluster))throw invalid();
                        long pos=(long)(Cidata.DATA+(cluster-2)*Cidata.SPC)*Cidata.SECTOR;
                        if(pos+buffer.length>disk.length())throw invalid();
                        used.set(cluster);disk.seek(pos);int amount=(int)Math.min(left,buffer.length);disk.readFully(buffer,0,amount);
                        if(out!=null)out.write(buffer,0,amount);
                        left-=amount;done+=amount;int next=u16(fat,cluster*2);
                        if(left==0){if(next<0xfff8)throw invalid();}else if(next<2||next>=0xfff8)throw invalid();
                        cluster=next;progress.report(done,size);
                    }
                    if(out!=null)out.getFD().sync();
                }
            }
            if(name!=null||!seen.containsAll(required.keySet())||!seen.containsAll(requested.keySet()))throw invalid();
            for(Map<String,Long> group:groups){
                boolean any=false;for(String key:group.keySet())if(seen.contains(key)){any=true;break;}
                if(any&&!seen.containsAll(group.keySet()))throw invalid();
            }
        }
    }
}
