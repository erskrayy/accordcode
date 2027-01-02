package su.accordcode.work;
import java.util.Arrays;
public final class ProviderFormTest {
    static int checks;
    static void yes(boolean value){checks++;if(!value)throw new AssertionError("Check "+checks);}
    static void no(Runnable action){try{action.run();throw new AssertionError("Expected rejection");}catch(IllegalArgumentException expected){checks++;}}
    public static void main(String[] args){
        yes(ProviderForm.title(" DeepSeek ").equals("DeepSeek"));no(()->ProviderForm.title(" "));
        yes(ProviderForm.url("https://api.deepseek.com/v1").equals("https://api.deepseek.com/v1"));
        yes(ProviderForm.url("http://127.0.0.1:8787/v1").equals("http://127.0.0.1:8787/v1"));
        yes(ProviderForm.url("http://[::1]:8787/v1").contains("[::1]"));
        no(()->ProviderForm.url("http://api.deepseek.com"));
        no(()->ProviderForm.url("https://key@api.deepseek.com"));
        no(()->ProviderForm.url("https://api.deepseek.com?key=secret"));
        no(()->ProviderForm.url("https://api.deepseek.com#secret"));
        no(()->ProviderForm.url("https://api.deepseek.com:70000"));
        no(()->ProviderForm.url("file:///tmp/x"));
        yes(Arrays.equals(ProviderForm.models(" deepseek-flash, deepseek-flash, beta "),new String[]{"deepseek-flash","beta"}));
        no(()->ProviderForm.models(" , "));no(()->ProviderForm.models("model id"));no(()->ProviderForm.models("a\nb"));
        no(()->ProviderForm.models("я".repeat(129)));
        String ids=String.join(",",java.util.stream.IntStream.range(0,32).mapToObj(Integer::toString).toArray(String[]::new));
        yes(ProviderForm.models(ids).length==32);no(()->ProviderForm.models(ids+",32"));
        no(()->ProviderForm.title("я".repeat(61)));
        no(()->ProviderForm.url("https://api.example.com/"+"a".repeat(2048)));
        no(()->ProviderForm.key("токен",false));
        yes(ProviderForm.key("",true).isEmpty());no(()->ProviderForm.key("",false));no(()->ProviderForm.key("dummy key",false));
        yes(ProviderForm.key("dummy-token",false).equals("dummy-token"));
        yes(ProviderForm.route("conn-123").equals("/desktop/connections/conn-123"));
        no(()->ProviderForm.route("../secret"));no(()->ProviderForm.route("a/b"));no(()->ProviderForm.route("a?b"));no(()->ProviderForm.route("a%2Fb"));
        yes(ProviderForm.protocolIndex("anthropic_messages")==2);yes(ProviderForm.protocolIndex("oauth")==-1);
        yes(ProviderForm.verification("missing_model").contains("Saved"));yes(!ProviderForm.verification("DUMMY-SECRET").contains("DUMMY-SECRET"));
        yes(ProviderForm.sameEndpoint("https://a.test/v1","responses","https://a.test/v1","responses"));
        yes(!ProviderForm.sameEndpoint("https://a.test/new","responses","https://a.test/v1","responses"));
        yes(!ProviderForm.sameEndpoint("https://a.test/v1","chat","https://a.test/v1","responses"));
        yes(!ProviderForm.discoveryFailure("DUMMY-SECRET").contains("DUMMY-SECRET"));
        System.out.println("ANDROID_PROVIDER_FORM_TEST_OK "+checks);
    }
}
