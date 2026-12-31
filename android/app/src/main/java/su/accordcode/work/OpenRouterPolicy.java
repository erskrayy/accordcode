package su.accordcode.work;

import java.net.URI;
import java.util.HashMap;
import java.util.Map;

/** External browser navigation is restricted to the exact documented PKCE URL. */
final class OpenRouterPolicy {
    private OpenRouterPolicy(){}
    static boolean validId(String id){return id!=null&&id.matches("[0-9a-f]{64}");}
    static boolean validUrl(String value){
        if(value==null||value.length()>512)return false;
        try{
            URI u=new URI(value);
            if(!"https".equals(u.getScheme())||!"openrouter.ai".equals(u.getRawAuthority())||
                    !"/auth".equals(u.getRawPath())||u.getRawFragment()!=null||u.getRawQuery()==null)return false;
            Map<String,String> params=new HashMap<>();
            for(String part:u.getRawQuery().split("&",-1)){
                int eq=part.indexOf('=');
                if(eq<=0||eq==part.length()-1||params.put(part.substring(0,eq),part.substring(eq+1))!=null)return false;
            }
            String challenge=params.get("code_challenge");
            return params.size()==3&&challenge!=null&&challenge.matches("[a-zA-Z0-9_-]{43}")&&
                    "S256".equals(params.get("code_challenge_method"))&&"AccordCode".equals(params.get("key_label"));
        }catch(Exception invalid){return false;}
    }
    /** Release the cancelled attempt once; submission transfers ownership away from the screen. */
    static final class ScreenAttempt{
        private Runnable cancel;
        ScreenAttempt(Runnable cancel){this.cancel=cancel;}
        void abandoned(){Runnable action=cancel;cancel=null;if(action!=null)action.run();}
        void submitted(){cancel=null;}
    }
}
