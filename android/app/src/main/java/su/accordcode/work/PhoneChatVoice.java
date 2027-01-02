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
import java.util.ArrayList;

/** Native phone-chat dictation. Explicit gesture only; never network speech or automatic send. */
final class PhoneChatVoice {
    static final int REQUEST_MIC=6413;
    interface Listener { void state(String value); void result(String text); void error(String message); }
    private final Activity activity;
    private final Handler timer=new Handler(Looper.getMainLooper());
    private SpeechRecognizer recognizer;
    private Listener listener;
    private boolean stopping;
    private final Runnable timeout=()->fail("On-device dictation timed out.");
    PhoneChatVoice(Activity activity){this.activity=activity;}
    boolean active(){return recognizer!=null;}
    void toggle(Listener callback){
        if(recognizer!=null){
            if(stopping){cancel();return;}
            try{stopping=true;listener.state("Transcribing…");recognizer.stopListening();timer.removeCallbacks(timeout);timer.postDelayed(timeout,20000);}
            catch(RuntimeException failure){fail("Could not stop dictation.");}
            return;
        }
        try{
            if(Build.VERSION.SDK_INT<31||!SpeechRecognizer.isOnDeviceRecognitionAvailable(activity)){
                callback.error("Install an on-device speech service (Android 12 or later).");return;
            }
            if(activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO)!=PackageManager.PERMISSION_GRANTED){
                callback.error("Grant microphone access, then tap the microphone again.");
                activity.requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO},REQUEST_MIC);return;
            }
            listener=callback;
            final SpeechRecognizer active=SpeechRecognizer.createOnDeviceSpeechRecognizer(activity);recognizer=active;
            active.setRecognitionListener(new RecognitionListener(){
                private boolean current(){return recognizer==active;}
                @Override public void onReadyForSpeech(Bundle p){if(current())callback.state("Listening on device…");}
                @Override public void onBeginningOfSpeech(){}
                @Override public void onRmsChanged(float n){}
                @Override public void onBufferReceived(byte[] bytes){}
                @Override public void onEndOfSpeech(){if(current()){stopping=true;callback.state("Transcribing…");}}
                @Override public void onError(int code){if(current())fail("No on-device transcript available. Check offline speech language and try again.");}
                @Override public void onResults(Bundle data){
                    if(!current())return;ArrayList<String> values=data==null?null:data.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if(values==null||values.isEmpty()||values.get(0)==null){fail("No speech recognized.");return;}
                    String value=values.get(0).trim();
                    if(value.isEmpty()||value.length()>16384){fail("No usable transcript recognized.");return;}
                    release();callback.state("");callback.result(value);
                }
                @Override public void onPartialResults(Bundle data){}
                @Override public void onEvent(int type,Bundle data){}
            });
            callback.state("Listening on device…");
            active.startListening(new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL,RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE,true).putExtra(RecognizerIntent.EXTRA_MAX_RESULTS,1));
            timer.postDelayed(timeout,60000);
        }catch(RuntimeException|LinkageError failure){release();callback.error("On-device dictation could not start.");}
    }
    void cancel(){Listener old=listener;release();if(old!=null)old.state("");}
    private void fail(String message){Listener old=listener;release();if(old!=null)old.error(message);}
    private void release(){
        timer.removeCallbacks(timeout);SpeechRecognizer old=recognizer;recognizer=null;listener=null;stopping=false;
        if(old!=null){try{old.cancel();}catch(RuntimeException ignored){}try{old.destroy();}catch(RuntimeException ignored){}}
    }
}
