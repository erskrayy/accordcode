package su.accordcode.work;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import java.io.IOException;

/** Explicit native OAuth action. One attempt at a time; no exported callback activity. */
final class AndroidProviderAuthHost {
    interface Callback {
        void onComplete(PhoneChatRepository.Profile profile);
        void onError(String message);
    }
    private static Attempt current;
    private AndroidProviderAuthHost(){}
    static synchronized Attempt begin(Activity activity,String label,String model,Callback listener) {
        if(current!=null)throw new IllegalStateException("Cancel the previous OpenRouter sign-in first.");
        if(activity==null||listener==null||label==null||label.trim().isEmpty()||model==null||model.trim().isEmpty())throw new IllegalArgumentException("Enter a connection name and model.");
        OpenRouterOAuth oauth;
        try{oauth=new OpenRouterOAuth();}catch(IOException e){throw new IllegalStateException("Cannot open a local sign-in callback.");}
        Attempt a=new Attempt(activity,oauth,label,model,listener);
        current=a;
        try{
            Intent i=new Intent(Intent.ACTION_VIEW,Uri.parse(oauth.authUrl()));
            i.addCategory(Intent.CATEGORY_BROWSABLE);
            activity.startActivity(i);
            new Thread(a::run,"openrouter-native-oauth").start();
            return a;
        }catch(Exception e){a.cancel();throw new IllegalStateException("Cannot open OpenRouter in a system browser.");}
    }
    static final class Attempt {
        final Activity activity;final OpenRouterOAuth oauth;final String label,model;final Callback listener;
        private boolean cancelled,finished;
        Attempt(Activity activity,OpenRouterOAuth oauth,String label,String model,Callback listener){this.activity=activity;this.oauth=oauth;this.label=label;this.model=model;this.listener=listener;}
        private void run(){
            try{
                String code=oauth.awaitCode(),key=oauth.exchange(code);
                final PhoneChatRepository.Profile profile;
                synchronized(this){
                    if(cancelled||oauth.expired())return;
                    profile=PhoneChatStore.get(activity.getApplicationContext()).createOpenRouterProfile(label,model,key);
                    finished=true;
                }
                activity.runOnUiThread(()->listener.onComplete(profile));
            }catch(Exception e){
                synchronized(this){if(cancelled)return;finished=true;}
                activity.runOnUiThread(()->listener.onError("OpenRouter sign-in failed or expired. No connection saved. If a key was created, revoke it at openrouter.ai/keys."));
            }finally{oauth.close();release(this);}
        }
        void cancel(){
            synchronized(this){if(finished||cancelled)return;cancelled=true;}
            oauth.close();release(this);
            activity.runOnUiThread(()->listener.onError("OpenRouter sign-in cancelled. If a key was created, revoke it at openrouter.ai/keys."));
        }
    }
    private static synchronized void release(Attempt a){if(current==a)current=null;}
}
