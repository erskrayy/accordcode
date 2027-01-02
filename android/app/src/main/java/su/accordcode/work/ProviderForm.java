package su.accordcode.work;

import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashSet;

/** Only non-secret, validated provider metadata is used to populate editor fields. */
final class ProviderForm {
    static final String[] LABELS={"OpenAI Chat Completions","OpenAI Responses","Anthropic Messages"};
    static final String[] PROTOCOLS={"open_ai_chat_completions","open_ai_responses","anthropic_messages"};
    static String title(String s){
        String value=s.trim();if(value.isEmpty()||value.getBytes(StandardCharsets.UTF_8).length>120)throw new IllegalArgumentException("Enter a connection name.");return value;
    }
    static String url(String s){
        String value=s.trim();
        try{
            URI u=URI.create(value);String host=u.getHost();String scheme=u.getScheme();
            if(value.getBytes(StandardCharsets.UTF_8).length>2048||host==null||u.getRawUserInfo()!=null||u.getRawFragment()!=null||u.getRawQuery()!=null||u.getPort()>65535)
                throw new IllegalArgumentException();
            if("https".equalsIgnoreCase(scheme))return value;
            if("http".equalsIgnoreCase(scheme)&&("127.0.0.1".equals(host)||"localhost".equalsIgnoreCase(host)||"[::1]".equals(host)||"::1".equals(host)))return value;
        }catch(IllegalArgumentException ignored){}
        throw new IllegalArgumentException("Use an HTTPS API endpoint (HTTP is allowed only inside Linux on loopback).");
    }
    static String[] models(String s){
        LinkedHashSet<String> ids=new LinkedHashSet<>();
        for(String raw:s.split(",")){
            String id=raw.trim();if(id.isEmpty())continue;
            if(id.getBytes(StandardCharsets.UTF_8).length>256||id.chars().anyMatch(c->Character.isWhitespace(c)||Character.isISOControl(c)))throw new IllegalArgumentException("Enter exact model IDs separated by commas.");
            ids.add(id);
        }
        if(ids.isEmpty()||ids.size()>32)throw new IllegalArgumentException("Enter 1–32 exact model IDs.");
        return ids.toArray(new String[0]);
    }
    static String key(String s,boolean existing){
        if(s.isEmpty()&&existing)return "";
        if(s.isEmpty()||s.length()>4096||s.chars().anyMatch(c->c<33||c>126))throw new IllegalArgumentException("Enter a valid API key.");
        return s;
    }
    static String route(String id){
        if(id==null||!id.matches("[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}"))throw new IllegalArgumentException("Invalid connection ID.");
        return "/desktop/connections/"+id;
    }
    static int protocolIndex(String protocol){
        for(int i=0;i<PROTOCOLS.length;i++)if(PROTOCOLS[i].equals(protocol))return i;
        return -1;
    }
    static boolean sameEndpoint(String baseUrl,String protocol,String savedUrl,String savedProtocol){
        return baseUrl.equals(savedUrl) && protocol.equals(savedProtocol);
    }
    static String discoveryFailure(String code){
        switch(code){
            case "unauthorized":return "The provider rejected the key.";
            case "key_required":return "Enter a key for this endpoint and protocol.";
            case "rate_limited":return "Provider rate limit reached. Retry later.";
            case "models_unsupported":return "This provider has no model catalog. Enter a model ID instead.";
            case "empty_catalog":return "The provider returned no model IDs.";
            default:return "Model list unavailable. Check the endpoint, or enter a model ID.";
        }
    }
    static String verification(String code){
        switch(code){
            case "ok":return "Saved. API endpoint and model discovery verified; inference balance is not checked.";
            case "missing_model":return "Saved. Endpoint responded, but one or more configured model IDs were not listed.";
            case "unauthorized":return "Saved. Provider rejected the API key. Edit the connection to replace it.";
            case "models_unsupported":return "Saved. This provider does not support model discovery; readiness is unverified.";
            case "invalid_endpoint":return "Saved. The API endpoint is invalid or unsupported.";
            case "dns":return "Saved. Provider hostname could not be resolved. Check Linux DNS.";
            case "tls":return "Saved. Provider TLS verification failed. Check the HTTPS address and certificates.";
            case "timeout":return "Saved. Provider discovery timed out. Check network and retry.";
            case "unreachable":return "Saved. Provider unreachable. Check URL and network.";
            case "secret_unavailable":return "Saved. Linux keyring could not read the key.";
            default:return "Saved. Provider verification failed; check protocol, URL and key.";
        }
    }
}
