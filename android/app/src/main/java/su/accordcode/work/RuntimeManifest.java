package su.accordcode.work;

import java.io.*;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.util.*;
import org.json.*;

/** This manifest is shipped inside the signed APK, not downloaded from a mutable URL. */
final class RuntimeManifest {
    static final long MIB=1024*1024L;
    static final long MAX_IMAGE=900*MIB, MAX_PACKAGES=128*MIB;
    static final String ASSET="embedded-guest/runtime-manifest.json";
    static final String PACKAGE_TAR="debian-packages.tar", PACKAGE_JSON="debian-packages.json";
    static final class Artifact {
        final String url, filename, hash, algorithm;
        String fallback;
        final long size;
        Artifact(String u,String f,String h,String a,long s){url=u;filename=f;hash=h;algorithm=a;size=s;}
    }
    final byte[] bytes;
    final Artifact image;
    final List<Artifact> packages;
    final long packageBytes;
    RuntimeManifest(byte[] raw)throws Exception{
        bytes=raw.clone();
        JSONObject m=new JSONObject(new String(raw,StandardCharsets.UTF_8));
        if(m.getInt("version")!=1||!"arm64".equals(m.getString("architecture")))throw new IOException("Linux failed: incompatible bundled runtime manifest.");
        JSONObject imageInfo=m.getJSONObject("image");
        String imageUrl=imageInfo.getString("url"),imageSha=imageInfo.getString("sha512");
        long imageSize=imageInfo.getLong("size");
        URI uri=new URI(imageUrl);
        String path=uri.getPath();
        if(!https(uri)||!"cloud.debian.org".equals(uri.getHost())||path==null||
            !path.matches("/images/cloud/trixie/[0-9]{8}-[0-9]+/debian-13-genericcloud-arm64-[0-9]{8}-[0-9]+\\.qcow2")||
            path.contains("/latest/")||path.contains("/../")||!imageSha.matches("[0-9a-f]{128}")||imageSize<=0||imageSize>MAX_IMAGE)
            throw new IOException("Linux failed: invalid pinned Debian image manifest.");
        image=new Artifact(imageUrl,"debian-base-"+imageSha.substring(0,16)+".qcow2",imageSha,"SHA-512",imageSize);
        JSONArray list=m.getJSONArray("packages");
        if(list.length()<1||list.length()>512)throw new IOException("Linux failed: invalid package count.");
        List<Artifact> entries=new ArrayList<>();Set<String> names=new HashSet<>();long total=0;
        for(int i=0;i<list.length();i++){
            JSONObject p=list.getJSONObject(i);String name=p.getString("filename"),url=p.getString("url"),hash=p.getString("sha256");long size=p.getLong("size");
            URI link=new URI(url);String pkgPath=link.getPath();
            if(!name.matches("[A-Za-z0-9][A-Za-z0-9.+_~%:-]{0,94}\\.deb")||!names.add(name)||
                !https(link)||!Arrays.asList("deb.debian.org","security.debian.org","snapshot.debian.org").contains(link.getHost())||
                pkgPath==null||!pkgPath.contains("/pool/")||pkgPath.contains("/../")||!pkgPath.endsWith("/"+name)||
                !hash.matches("[0-9a-f]{64}")||size<=0||size>MAX_PACKAGES||total+size>MAX_PACKAGES)
                throw new IOException("Linux failed: invalid pinned package manifest.");
            Artifact artifact=new Artifact(url,name,hash,"SHA-256",size);
            if(p.has("fallback_url")){
                String fallback=p.getString("fallback_url");
                URI backup=new URI(fallback);
                if(!https(backup)||!"snapshot.debian.org".equals(backup.getHost())||!backup.getPath().matches("/file/[0-9a-f]{40}"))
                    throw new IOException("Linux failed: invalid official package fallback.");
                artifact.fallback=fallback;
            }
            total+=size;entries.add(artifact);
        }
        packages=Collections.unmodifiableList(entries);packageBytes=total;
    }
    private static boolean https(URI u){return "https".equals(u.getScheme())&&u.getPort()==-1&&u.getUserInfo()==null&&u.getFragment()==null&&u.getQuery()==null;}
    static RuntimeManifest read(InputStream in)throws Exception{
        ByteArrayOutputStream b=new ByteArrayOutputStream();byte[] buf=new byte[4096];for(int n;(n=in.read(buf))!=-1;){if(b.size()+n>1024*1024)throw new IOException("Linux failed: bundled manifest too large.");b.write(buf,0,n);}return new RuntimeManifest(b.toByteArray());
    }
}
