package su.accordcode.work;
public final class OpenRouterPolicyTest {
    static int checks;
    static void ok(boolean b){if(!b)throw new AssertionError("OpenRouter policy #"+checks);checks++;}
    public static void main(String[] args){
        String valid="https://openrouter.ai/auth?code_challenge="+"a".repeat(43)+"&code_challenge_method=S256&key_label=AccordCode";
        ok(OpenRouterPolicy.validUrl(valid));
        ok(OpenRouterPolicy.validId("a".repeat(64)));
        ok(!OpenRouterPolicy.validId("A".repeat(64)));
        ok(!OpenRouterPolicy.validId(null));
        ok(!OpenRouterPolicy.validUrl(valid.replace("https:","http:")));
        ok(!OpenRouterPolicy.validUrl(valid.replace("openrouter.ai","openrouter.ai.evil.invalid")));
        ok(!OpenRouterPolicy.validUrl(valid.replace("openrouter.ai","evil.invalid@openrouter.ai")));
        ok(!OpenRouterPolicy.validUrl(valid.replace("openrouter.ai","openrouter.ai:443")));
        ok(!OpenRouterPolicy.validUrl(valid.replace("/auth?","/auth/../auth?")));
        ok(!OpenRouterPolicy.validUrl(valid+"&key_label=AccordCode"));
        ok(!OpenRouterPolicy.validUrl(valid+"&redirect_uri=https://evil.invalid"));
        ok(!OpenRouterPolicy.validUrl(valid+"#fragment"));
        ok(!OpenRouterPolicy.validUrl(valid.replace("S256","plain")));
        ok(!OpenRouterPolicy.validUrl(valid.replace("AccordCode","Accord%43ode")));
        ok(!OpenRouterPolicy.validUrl(valid.replace("a".repeat(43),"a".repeat(42))));
        int[] cancel={0};OpenRouterPolicy.ScreenAttempt abandoned=new OpenRouterPolicy.ScreenAttempt(()->cancel[0]++);
        abandoned.abandoned();abandoned.abandoned();ok(cancel[0]==1);
        OpenRouterPolicy.ScreenAttempt submitted=new OpenRouterPolicy.ScreenAttempt(()->cancel[0]++);
        submitted.submitted();submitted.abandoned();ok(cancel[0]==1);
        System.out.println("ANDROID_OPENROUTER_POLICY_TEST_OK "+checks);
    }
}
