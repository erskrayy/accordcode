package su.accordcode.work;

import org.json.JSONArray;
import org.json.JSONObject;

public final class UpdatesTest{
    static void check(boolean ok,String why){if(!ok)throw new AssertionError(why);}
    static JSONObject release(String tag,String name,String host,boolean draft)throws Exception{
        return new JSONObject().put("tag_name",tag).put("draft",draft).put("prerelease",false)
            .put("html_url","https://"+host+"/erskrayy/accordcode/releases/tag/"+tag)
            .put("assets",new JSONArray().put(new JSONObject().put("name",name).put("size",123)
                .put("digest","sha256:"+String.format("%064d",0)).put("state","uploaded").put("browser_download_url","https://"+host+"/erskrayy/accordcode/releases/download/"+tag+"/"+name)));
    }
    public static void main(String[] args)throws Exception{
        String[] ascending={"0.1.4","0.1.5-preview","0.1.5-rc.2","0.1.5-rc.10","0.1.5","0.1.6-beta","1.0.0"};
        for(int i=1;i<ascending.length;i++)check(ReleaseVersion.parse(ascending[i-1]).compareTo(ReleaseVersion.parse(ascending[i]))<0,"precedence "+ascending[i]);
        check(ReleaseVersion.parse("v0.1.5+dev").compareTo(ReleaseVersion.parse("0.1.5"))==0,"build metadata");
        for(String bad:new String[]{"v01.1.0","garbage","0.1.5-01","0.1","99999999999999999999999.1.2"})check(ReleaseVersion.parse(bad)==null,"bad version");
        String path="/erskrayy/accordcode/releases/download/android-v1.0.0/AccordCode-Android-1.0.0.apk";
        check(Updates.safeGitHub("https://github.com"+path,path),"official asset");
        for(String bad:new String[]{"http://github.com"+path,"https://github.com.evil"+path,"https://github.com@evil.example"+path,
                "https://user@github.com"+path,"https://github.com:443"+path,"https://github.com"+path+"?token=a","https://github.com"+path+"#x",
                "https://github.com/erskrayy/OTHER/releases/download/android-v1.0.0/AccordCode-Android-1.0.0.apk"})
            check(!Updates.safeGitHub(bad,path),"bad asset URL");
        JSONArray list=new JSONArray().put(release("android-v0.0.1","AccordCode-Android-0.0.1.apk","evil.example",false))
            .put(release("android-v0.0.2","AccordCode-Android-0.0.2.apk","github.com",true))
            .put(release("android-v0.0.3","AccordCode-Android-0.0.3.apk.zip","github.com",false))
            .put(release("android-v0.0.0-preview","AccordCode-Android-0.0.0-preview.apk","github.com",false))
            .put(release("0.0.9-preview","AccordCode-Android-0.0.9-preview.apk","github.com",false))
            .put(release("0.0.8","AccordCode-Android-0.0.8.apk","github.com",false).put("prerelease",true))
            .put(release("0.0.0","AccordCode-Android-0.0.0.apk","github.com",false));
        list.put(release("1.0.7","AccordCode-Android-1.0.7.apk","github.com",false))
            .put(release("0.1.7","AccordCode-Android-0.1.7.apk","github.com",false));
        check(Updates.latest(new JSONArray().put(release("1.0.7","AccordCode-Android-1.0.7.apk","github.com",false)))==null,"ignore older Android series");
        JSONObject incomplete=release("0.0.7","AccordCode-Android-0.0.7.apk","github.com",false);
        incomplete.remove("prerelease");list.put(incomplete);
        check(Updates.latest(list).tag.equals("0.0.0"),"stable APK only; reject higher preview, marked prerelease, missing metadata");
        check(Updates.latest(new JSONArray().put(release("0.0.2-preview","AccordCode-Android-0.0.2-preview.apk","github.com",false)))==null,"preview-only is not stable");
        Updates.Release stable=Updates.latest(new JSONArray().put(release("0.0.2","AccordCode-Android-0.0.2.apk","github.com",false)));
        check(stable!=null&&stable.version.compareTo(ReleaseVersion.parse("0.0.2-preview"))>0,"published stable upgrades same-version preview");
        check(Updates.latest(new JSONArray().put(release("v9.9.9","desktop.apk","github.com",false)))==null,"no verified release");
        list.put(release("android-v0.0.2","AccordCode-Android-0.0.2.apk","github.com",false));
        check(Updates.latest(list).version.compareTo(ReleaseVersion.parse("0.0.1"))>0,"new series upgrade");
        JSONObject unsigned=release("0.0.2","AccordCode-Android-0.0.2.apk","github.com",false);
        unsigned.getJSONArray("assets").getJSONObject(0).remove("digest");
        check(Updates.latest(new JSONArray().put(unsigned))==null,"digest required");
        System.out.println("ANDROID_UPDATES_TEST_OK");
    }
}
