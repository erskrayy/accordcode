package su.accordcode.work;

import java.util.regex.Pattern;
import java.util.regex.Matcher;

/** SemVer precedence for release tags, including preview/rc prereleases. */
final class ReleaseVersion implements Comparable<ReleaseVersion> {
    private static final Pattern FORMAT = Pattern.compile(
        "^v?(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)\\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\\.[0-9A-Za-z-]+)*))?(?:\\+[0-9A-Za-z-]+(?:\\.[0-9A-Za-z-]+)*)?$");
    final long major,minor,patch;
    final String[] pre;

    private ReleaseVersion(long major,long minor,long patch,String[] pre){
        this.major=major;this.minor=minor;this.patch=patch;this.pre=pre;
    }
    static ReleaseVersion parse(String raw){
        if(raw==null||raw.length()>100)return null;
        Matcher m=FORMAT.matcher(raw);
        if(!m.matches())return null;
        try{
            String[] pre=m.group(4)==null?new String[0]:m.group(4).split("\\.");
            for(String x:pre)if(x.matches("[0-9]+")&&x.length()>1&&x.charAt(0)=='0')return null;
            return new ReleaseVersion(Long.parseLong(m.group(1)),Long.parseLong(m.group(2)),Long.parseLong(m.group(3)),pre);
        }catch(NumberFormatException e){return null;}
    }
    @Override public int compareTo(ReleaseVersion other){
        int r=Long.compare(major,other.major);if(r!=0)return r;
        r=Long.compare(minor,other.minor);if(r!=0)return r;
        r=Long.compare(patch,other.patch);if(r!=0)return r;
        if(pre.length==0||other.pre.length==0)return Boolean.compare(pre.length==0,other.pre.length==0);
        for(int i=0;i<Math.min(pre.length,other.pre.length);i++){
            String a=pre[i],b=other.pre[i];
            boolean an=a.matches("[0-9]+"),bn=b.matches("[0-9]+");
            if(an&&bn){
                r=Integer.compare(a.length(),b.length());
                if(r==0)r=a.compareTo(b);
            }else if(an!=bn)r=an?-1:1;
            else r=a.compareTo(b);
            if(r!=0)return r;
        }
        return Integer.compare(pre.length,other.pre.length);
    }
}
