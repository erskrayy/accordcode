package su.accordcode.work;

import java.security.KeyFactory;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.spec.X509EncodedKeySpec;
import java.util.Base64;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.IOException;
import java.net.URI;
import java.net.URL;
import java.net.HttpURLConnection;
import java.nio.charset.StandardCharsets;

/** Read-only stable release metadata from the fixed official repository. No user authentication. */
final class Updates {
    private static final String[] PINS = {"MIIBojANBgkqhkiG9w0BAQEFAAOCAY8AMIIBigKCAYEAjSmzGIQE0cdI8GIi2M/7wBj4+QiGrAw00988AmsO3r9iN+N8qju503nt8B1QUZ6l8EPHW5b+TpGNcgLlBMRzxCOi4WUi4aUHtlB9wL3lu4XPf2mwtDYJPVMZJ+bNhe1H7g4AqvQmHj/+rTVE0Ddo8RIgwlhwdvVAmvGByIf+8n6kXOT/W89Vhvrh2EVzYzYqZO+xGWE2p0ibbWNAaV0PYRNyfhB+cxGi8Fstu1r1EO6GqcsiwbXvl+MFxbT8mnNRszFCATPjeyn9NrrjIvy62kO+sfZYFZzXDvfvS3zI9nlVx0ILTWvtjKm0mIaOsTgSP3xiWUkADX+kCD1URZm+17j7HY7Zh+P2zHtJMhLfNcYDbhqavOKjtinfTL5LrdrWlGz8WUKWhopwb0RLIG9LJfHsVkSxQlx9AMy/ahCYvDrtrBeXi8cUGQg+JNdH4B4tJ27qk8mib/HLlgC5Z1UMh/0GXSpyw0KWpfshu/DB5dhPkW7uCUnJcbs1/B3Pqo5xAgMBAAE="};
    private static final String API="https://api.github.com/repos/erskrayy/accordcode/releases?per_page=20";
    private static final String REPO_PATH="/erskrayy/accordcode/releases/";
    static final class Release{
        final String tag, asset, page, download, digest;
        final ReleaseVersion version;
        long size, code;
        Release(String tag,String asset,String page,String download,String digest,ReleaseVersion version){
            this.tag=tag;this.asset=asset;this.page=page;this.download=download;this.digest=digest;this.version=version;
        }
    }

    static String fingerprint(byte[] cert)throws Exception{
        StringBuilder out=new StringBuilder();
        for(byte b:MessageDigest.getInstance("SHA-256").digest(cert))out.append(String.format("%02x",b&255));
        return out.toString();
    }

    private static byte[] readAsset(String url,int limit)throws Exception{
        for(int hops=0;hops<4;hops++){
            HttpURLConnection conn=(HttpURLConnection)new URL(url).openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(5000);conn.setReadTimeout(5000);conn.setUseCaches(false);
            try{
                int status=conn.getResponseCode();
                if(status==302||status==301||status==307||status==308){
                    URI next=new URI(conn.getHeaderField("Location"));
                    String host=next.getRawAuthority();
                    if(!"https".equals(next.getScheme())||next.getRawFragment()!=null||
                       !("release-assets.githubusercontent.com".equals(host)||"objects.githubusercontent.com".equals(host)))
                        throw new IOException("Unexpected asset redirect");
                    url=next.toASCIIString();
                    continue;
                }
                if(status!=200)throw new IOException("Missing Android signature or statement");
                try(InputStream in=conn.getInputStream()){
                    ByteArrayOutputStream body=new ByteArrayOutputStream();
                    byte[] buf=new byte[1024];
                    for(int n;(n=in.read(buf))!=-1;){
                        if(body.size()+n>limit)throw new IOException("Android metadata too large");
                        body.write(buf,0,n);
                    }
                    return body.toByteArray();
                }
            }finally{conn.disconnect();}
        }
        throw new IOException("Too many redirects");
    }

    // Exact ASCII fields terminated by LF. Signature is checked before decoding.
    static void authenticate(Release r,byte[] raw,byte[] sig,String pkg,String cert,long installedCode,
                             String installedVersion,long now)throws Exception{
        boolean valid=false;
        if(raw.length>2048||sig.length!=384)throw new IOException("Bad Android metadata length");
        for(String pin:PINS){
            Signature verifier=Signature.getInstance("SHA256withRSA");
            verifier.initVerify(KeyFactory.getInstance("RSA").generatePublic(
                new X509EncodedKeySpec(Base64.getDecoder().decode(pin))));
            verifier.update(raw);
            if(verifier.verify(sig)){valid=true;break;}
        }
        if(!valid)throw new IOException("Untrusted Android statement");
        String[] f=new String(raw,StandardCharsets.US_ASCII).split("\n",-1);
        if(f.length!=13||!f[12].isEmpty()||!"AccordCode-Android-v1".equals(f[0])||
           !"su.accordcode.agent".equals(pkg)||!pkg.equals(f[1])||!cert.matches("[0-9a-f]{64}")||!cert.equals(f[2])||
           !r.tag.equals(f[3])||!r.asset.equals(f[4])||!f[5].matches("[1-9][0-9]{0,9}")||
           !Long.toString(r.size).equals(f[6])||!r.digest.equals("sha256:"+f[7])||!f[7].matches("[0-9a-f]{64}")||
           !f[8].matches("[0-9a-f]{40}")||!f[9].matches("[1-9][0-9]{0,9}")||
           !f[10].matches("[1-9][0-9]{0,9}")||!f[11].matches("[1-9][0-9]{0,9}"))
            throw new IOException("Inconsistent APK identity");
        long code=Long.parseLong(f[5]),build=Long.parseLong(f[9]),issued=Long.parseLong(f[10]),expires=Long.parseLong(f[11]);
        ReleaseVersion installed=ReleaseVersion.parse(installedVersion);
        if(build<10021||code>2100000000L||code<installedCode||installed==null||r.version.compareTo(installed)<0||
           (code==installedCode&&r.version.compareTo(installed)!=0)||issued>now+300||expires<=now||
           expires<=issued||expires-issued>31L*86400)throw new IOException("Stale Android statement");
        r.code=code;
    }

    static Release findLatest(String pkg,String cert,long installedCode,String installedVersion)throws Exception{
        if(PINS.length==0||!"su.accordcode.agent".equals(pkg))throw new IOException("No pinned stable channel");
        HttpURLConnection conn=(HttpURLConnection)new URL(API).openConnection();
        conn.setInstanceFollowRedirects(false);conn.setConnectTimeout(5000);conn.setReadTimeout(5000);conn.setUseCaches(false);
        conn.setRequestProperty("Accept","application/vnd.github+json");conn.setRequestProperty("User-Agent","AccordCode-Android");
        try{
            int code=conn.getResponseCode();
            if(code!=200)throw new IOException("GitHub releases returned HTTP "+code+".");
            try(InputStream in=conn.getInputStream()){
                ByteArrayOutputStream out=new ByteArrayOutputStream();byte[] buf=new byte[8192];
                for(int n;(n=in.read(buf))!=-1;){
                    if(out.size()+n>2*1024*1024)throw new IOException("Release list is too large.");
                    out.write(buf,0,n);
                }
                Release r=latest(new JSONArray(new String(out.toByteArray(),StandardCharsets.UTF_8)));
                if(r==null)return null;
                String asset=r.download+".manifest";
                authenticate(r,readAsset(asset,2048),readAsset(asset+".sig",384),pkg,cert,installedCode,
                             installedVersion,System.currentTimeMillis()/1000);
                return r;
            }
        }finally{conn.disconnect();}
    }

    static Release latest(JSONArray releases){
        Release best=null;
        for(int i=0;i<releases.length();i++){
            JSONObject r=releases.optJSONObject(i);
            if(r==null||r.optBoolean("draft",true)||r.optBoolean("prerelease",true))continue;
            String tag=r.optString("tag_name",""), page=r.optString("html_url","");
            String versionText=tag.startsWith("android-v")?tag.substring("android-v".length()):tag.startsWith("v")?tag.substring(1):tag;
            ReleaseVersion version=ReleaseVersion.parse(versionText);
            // Earlier Android releases used both 0.1.x and 1.x. Never offer these to a 0.0.x install.
            if(!versionText.matches("0[.]0[.](0|[1-9][0-9]{0,5})")||version==null||version.major!=0||version.minor!=0)continue;
            if(version.pre.length!=0||!safeGitHub(page,REPO_PATH+"tag/"+tag))continue;
            JSONArray assets=r.optJSONArray("assets");
            if(assets==null)continue;
            for(int j=0;j<assets.length();j++){
                JSONObject a=assets.optJSONObject(j);if(a==null)continue;
                String name=a.optString("name",""),download=a.optString("browser_download_url","");
                // Official generic Android APK, not a similarly named ZIP/checksum or unknown architecture-specific asset.
                if(!name.equals("AccordCode-Android-"+versionText+".apk")
                    ||name.length()>120||a.optLong("size",0)<=0||!a.optString("state","").equals("uploaded")
                    ||!safeGitHub(download,REPO_PATH+"download/"+tag+"/"+name))continue;
                String digest=a.optString("digest","");
                if(!digest.matches("sha256:[0-9a-f]{64}")||a.optLong("size",0)>1073741824L)continue;
                Release candidate=new Release(tag,name,page,download,digest,version);
                candidate.size=a.optLong("size",0);
                if(best==null||candidate.version.compareTo(best.version)>0)best=candidate;
            }
        }
        return best;
    }

    static boolean safeGitHub(String raw,String exactPath){
        try{
            URI u=new URI(raw);
            return "https".equals(u.getScheme())&&"github.com".equals(u.getHost())
                &&"github.com".equals(u.getRawAuthority())&&u.getRawUserInfo()==null&&u.getPort()==-1
                &&u.getRawQuery()==null&&u.getRawFragment()==null&&exactPath.equals(u.getRawPath())
                &&!exactPath.contains("/../")&&!exactPath.contains("/./");
        }catch(Exception e){return false;}
    }
}
