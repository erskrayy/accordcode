package su.accordcode.work;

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
    private static final String API="https://api.github.com/repos/erskrayy/accordcode/releases?per_page=20";
    private static final String REPO_PATH="/erskrayy/accordcode/releases/";
    static final class Release{
        final String tag, asset, page, download, digest;
        final ReleaseVersion version;
        Release(String tag,String asset,String page,String download,String digest,ReleaseVersion version){
            this.tag=tag;this.asset=asset;this.page=page;this.download=download;this.digest=digest;this.version=version;
        }
    }

    static Release findLatest()throws Exception{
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
                return latest(new JSONArray(new String(out.toByteArray(),StandardCharsets.UTF_8)));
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
            if(version==null||version.major!=0||version.minor!=0)continue;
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
                if(!digest.matches("sha256:[0-9a-fA-F]{64}"))digest="";
                Release candidate=new Release(tag,name,page,download,digest,version);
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
