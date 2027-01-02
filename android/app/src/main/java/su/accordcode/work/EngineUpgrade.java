package su.accordcode.work;

import java.io.IOException;
import org.json.JSONObject;

/** The signed app accepts only its own new engine or the verified published
 * 0.1.7 (1.0.2–1.0.4), 0.1.8 (1.0.5), 0.1.9 (1.0.6–1.0.7) or the first public 0.0.1 payload. No arbitrary seed code. */
final class EngineUpgrade {
    static final String PREVIOUS_SHA="e44275229daf612a4871e4f6d85ad119246439b1cdb0fa231fa919bf12a6f094";
    static final String PREVIOUS_105_SHA="08adb3e230dfd6769c3f2b682a7721787298fefe7d0f94899e143a7ab1924f1a";
    static final String PREVIOUS_107_SHA="cf93a8d9d6b2cf230d3004e9c1688328c16307d587ea1fde36302c27d0aa54c7";
    // Published v0.0.1 APK SHA256 8fd74d8733ab7272ab1e64e6baea46a8d743f7ecac1e5c259933723ce6120221;
    // the extracted embedded engine digest matches its packaged engine.sha256.
    static final String PREVIOUS_001_SHA="c70a97d6dfe771fe3a5295f378f0cafcfb8996f5d71465b4a2f7bba651337dba";
    // Private Harness QA build signed by the same development certificate.
    static final String PREVIOUS_HARNESS_QA_SHA="958974f67cc86a24576215f9a562459f8d0db44f3d3c5c95297b2d592552581e";
    static final String PREVIOUS_REDESIGN_QA_SHA="b297077caf879f0b9e716d2685c92ab3eac1e20800bf9b5b38d90c97bf118019";
    static final String PREVIOUS_FULL_QA_SHA="9afdc9b7c5ad4c32daa93b7525c7ba4aabbc82967a87b98b98c87703767e3359";
    static final String PREVIOUS_OAUTH_QA_SHA="74eca71b5a805aa3af4fc6f81491341aa1eb65866779590f00a6e8844e1cb8d6";
    static final String PREVIOUS_FINAL_QA_SHA="41870273a2f58662cd48ccffcb0cef09a66152e069ca5f9cbdd5f0f82b6bfce7";
    static final String PREVIOUS_DUO_QA_SHA="fc2ca6816f00a84a45789429194dfb6b4d32f973ba9b840e5392414dd097e2ae";
    static final String PREVIOUS_DUO_10018_SHA="c3b0b07c6174f3ef8fc6b6808adf6c4c45b5d255433ba7613b29ba184b52ac13";
    // Previous signed private harness QA APKs (10029 and 10030 share the engine).
    static final String PREVIOUS_10020_QA_SHA="dd832897115a8086dd26297c15185e0f7c0b7d03999758600cdd45bb30beeda8";
    static final String PREVIOUS_10027_QA_SHA="dd6783bc2ba6012d8564662b713e68a474728986dbdf70619b89bfc55b7cdb83";
    static final String PREVIOUS_10030_QA_SHA="317ce696a0a913c8b0736d28fa20cf8468e44204fa932678b0e904a23ddd3e6c";
    // Signed private QA10035 APK SHA-256 93dcb7391ca7697a94e1f0fc48c848795cafadbea38f5bfc312aba40b2841aa2.
    // The verified embedded engine and prepared-image manifest agree on this pin.
    static final String PREVIOUS_10035_QA_SHA="10f10dbe0cb1cfe7288fd4e625ceeeac692a6c3610d663f9fe42f511eb2d1044";
    static final String TARGET_VERSION="0.0.1";
    static boolean trustedPrevious(String oldHash,String targetHash){
        return oldHash!=null&&targetHash!=null&&targetHash.matches("[0-9a-f]{64}")&&(oldHash.equals(targetHash)||oldHash.equals(PREVIOUS_SHA)||oldHash.equals(PREVIOUS_105_SHA)||oldHash.equals(PREVIOUS_107_SHA)||oldHash.equals(PREVIOUS_001_SHA)||oldHash.equals(PREVIOUS_HARNESS_QA_SHA)||oldHash.equals(PREVIOUS_REDESIGN_QA_SHA)||oldHash.equals(PREVIOUS_FULL_QA_SHA)||oldHash.equals(PREVIOUS_OAUTH_QA_SHA)||oldHash.equals(PREVIOUS_FINAL_QA_SHA)||oldHash.equals(PREVIOUS_DUO_QA_SHA)||oldHash.equals(PREVIOUS_DUO_10018_SHA)||oldHash.equals(PREVIOUS_10020_QA_SHA)||oldHash.equals(PREVIOUS_10027_QA_SHA)||oldHash.equals(PREVIOUS_10030_QA_SHA)||oldHash.equals(PREVIOUS_10035_QA_SHA));
    }
    static boolean needsSeedRebuild(String pending,String seeded,String target)throws IOException{
        if(pending!=null&&!trustedPrevious(pending,target))
            throw new IOException("Linux failed: unknown pending engine upgrade; existing disk preserved.");
        // An interrupted pinned upgrade must pass full seed verification again on a newer release.
        return !target.equals(seeded)||(pending!=null&&!target.equals(pending));
    }
    /** An installed 1.0.5 runtime already emits its own verified hash before
     * the replacement worker stops it. Ignore only a pinned older hash while
     * migration is pending and before the new runtime has been attested. */
    static boolean isPreviousAttestation(JSONObject m,String expected,boolean pending,boolean attested){
        String reported=m.optString("engine_sha256","");
        return pending&&!attested&&expected!=null&&!expected.equals(reported)&&trustedPrevious(reported,expected);
    }
    static void verifyAttestation(JSONObject m,String expected)throws IOException{
        String reported=m.optString("engine_sha256","");
        if(expected==null||!reported.matches("[0-9a-f]{64}")||!expected.equals(reported))
            throw new IOException("Linux failed: verified guest engine hash does not match this update; original disk preserved.");
    }
    static boolean acceptVersion(String expectedHash,String actual){
        return expectedHash==null||TARGET_VERSION.equals(actual); // legacy preview remains supported without migration
    }
}
