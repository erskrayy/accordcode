package su.accordcode.work;

import java.io.IOException;
import org.json.JSONObject;

/** The signed app accepts only its own new engine or the verified published
 * 0.1.7 (1.0.2–1.0.4) or 0.1.8 (1.0.5) payload. No arbitrary seed code. */
final class EngineUpgrade {
    static final String PREVIOUS_SHA="e44275229daf612a4871e4f6d85ad119246439b1cdb0fa231fa919bf12a6f094";
    static final String PREVIOUS_105_SHA="08adb3e230dfd6769c3f2b682a7721787298fefe7d0f94899e143a7ab1924f1a";
    static final String TARGET_VERSION="0.1.9";
    static boolean trustedPrevious(String oldHash,String targetHash){
        return oldHash!=null&&targetHash!=null&&targetHash.matches("[0-9a-f]{64}")&&(oldHash.equals(targetHash)||oldHash.equals(PREVIOUS_SHA)||oldHash.equals(PREVIOUS_105_SHA));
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
