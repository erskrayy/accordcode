package su.accordcode.work;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.webkit.WebView;
import android.widget.Toast;
import org.json.JSONObject;
import java.util.ArrayList;

/** Gesture-only, foreground Android on-device speech recognizer. Never uses the
 * default network-capable recognizer or the embedded/remote Linux engine. */
final class VoiceDictation {
    static final int REQUEST_MIC = 6412;
    private final Activity activity;
    private final Handler timer = new Handler(Looper.getMainLooper());
    private SpeechRecognizer recognizer;
    private WebView target;
    private boolean stopping;
    private final Runnable timeout = () -> fail("On-device voice recognition timed out.");

    VoiceDictation(Activity activity) { this.activity = activity; }
    static boolean supported(Activity activity) {
        try {
            return Build.VERSION.SDK_INT >= 31 && SpeechRecognizer.isOnDeviceRecognitionAvailable(activity);
        } catch (RuntimeException | LinkageError failure) { return false; }
    }
    static void send(WebView view, String state, String key, String value) {
        if (view == null) return;
        try {
            JSONObject detail = new JSONObject().put("state", state);
            if (key != null) detail.put(key, value);
            view.evaluateJavascript("window.dispatchEvent(new CustomEvent('accordcode:voice',{detail:" +
                    detail.toString().replace("\u2028", "\\u2028").replace("\u2029", "\\u2029") + "}))", null);
        } catch (Exception ignored) {}
    }
    void start(WebView view) {
        if (recognizer != null) return;
        if (!supported(activity)) {
            send(view,"error","message","On-device speech recognition is unavailable. Android 12+ with an offline speech service is required.");
            return;
        }
        if (activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            send(view,"idle", null,null);
            Toast.makeText(activity,"Microphone permission is only used for on-device dictation. Tap the microphone again after granting it.",Toast.LENGTH_LONG).show();
            activity.requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO},REQUEST_MIC);
            return;
        }
        target = view;
        try {
            final SpeechRecognizer active = SpeechRecognizer.createOnDeviceSpeechRecognizer(activity);
            recognizer = active;
            active.setRecognitionListener(new RecognitionListener() {
                private boolean current() { return recognizer == active; }
                @Override public void onReadyForSpeech(Bundle p) { if(current())send(target,"recording",null,null); }
                @Override public void onBeginningOfSpeech() {}
                @Override public void onRmsChanged(float rms) {}
                @Override public void onBufferReceived(byte[] buffer) {}
                @Override public void onEndOfSpeech() { if(current())transcribing(); }
                @Override public void onError(int code) {
                    if(!current())return;
                    switch(code) {
                        case SpeechRecognizer.ERROR_NO_MATCH:
                        case SpeechRecognizer.ERROR_SPEECH_TIMEOUT:
                            fail("No speech recognized."); break;
                        case SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS:
                            fail("Microphone permission denied."); break;
                        case SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE:
                        case SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED:
                            fail("Install the phone's offline speech language in Android speech settings."); break;
                        default: fail("On-device speech recognition failed."); break;
                    }
                }
                @Override public void onResults(Bundle data) {
                    if(!current())return;
                    ArrayList<String> results = data == null ? null : data.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if(results == null || results.isEmpty() || results.get(0)==null || results.get(0).trim().isEmpty()) {
                        fail("No speech recognized."); return;
                    }
                    String text=results.get(0).trim();
                    if(text.length()>16384){fail("Voice transcript is too long.");return;}
                    WebView view = target;
                    release();
                    send(view,"result","text",text);
                }
                @Override public void onPartialResults(Bundle data) {}
                @Override public void onEvent(int kind, Bundle params) {}
            });
            Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                    .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE,true)
                    .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS,false)
                    .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS,1);
            Toast.makeText(activity,"Dictation uses your phone's on-device speech service, not an AI provider.",Toast.LENGTH_SHORT).show();
            send(target,"recording",null,null);
            active.startListening(intent);
            timer.postDelayed(timeout,60000);
        } catch (RuntimeException | LinkageError failure) { fail("On-device speech recognition could not start."); }
    }
    private void transcribing() {
        stopping=true;
        timer.removeCallbacks(timeout);
        timer.postDelayed(timeout,20000);
        send(target,"transcribing",null,null);
    }
    void stop(WebView view) {
        if(target!=view || recognizer==null || stopping)return;
        try { transcribing();recognizer.stopListening(); }
        catch(RuntimeException failure){fail("Could not stop on-device voice recognition.");}
    }
    void cancel(boolean notify) {
        WebView view=target;
        release();
        if(notify && view!=null)send(view,"idle",null,null);
    }
    private void fail(String message) {
        WebView view=target;
        release();
        if(view!=null)send(view,"error","message",message);
    }
    private void release() {
        timer.removeCallbacks(timeout);
        SpeechRecognizer old=recognizer;
        recognizer=null;target=null;stopping=false;
        if(old!=null) {
            try{old.cancel();}catch(RuntimeException ignored){}
            try{old.destroy();}catch(RuntimeException ignored){}
        }
    }
}
