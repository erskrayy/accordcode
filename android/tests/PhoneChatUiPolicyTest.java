package su.accordcode.work;
public final class PhoneChatUiPolicyTest {
    private static int n;
    private static void check(boolean value){if(!value)throw new AssertionError("Phone UI policy "+(n+1));n++;}
    public static void main(String[] args){
        check(PhoneChatUiPolicy.acceptsNavigation(true,7,7));
        check(!PhoneChatUiPolicy.acceptsNavigation(false,7,7));
        check(!PhoneChatUiPolicy.acceptsNavigation(true,8,7));
        check(PhoneChatUiPolicy.running("chat-a","chat-a"));
        check(!PhoneChatUiPolicy.running("chat-a","chat-b"));
        check(!PhoneChatUiPolicy.running(null,null));
        check(PhoneChatUiPolicy.canSend("chat-a",null,true,"привет",12));
        check(!PhoneChatUiPolicy.canSend("chat-a",null,true,"привет",11));
        check(!PhoneChatUiPolicy.canSend("chat-a","chat-a",true,"text",32));
        check(!PhoneChatUiPolicy.canSend("chat-a","chat-b",true,"text",32));
        check(!PhoneChatUiPolicy.canSend("chat-a",null,false,"text",32));
        check(!PhoneChatUiPolicy.canSend(null,null,true,"text",32));
        check(!PhoneChatUiPolicy.canSend("chat-a",null,true,"   ",32));
        check(PhoneChatUiPolicy.fits("😀",4)&&!PhoneChatUiPolicy.fits("😀",3));
        check("draft\n\nAttachment:\nhello".equals(PhoneChatUiPolicy.attach("draft","hello",32)));
        check(PhoneChatUiPolicy.attach("draft","hello",8)==null);
        check(PhoneChatUiPolicy.attach("draft","binary\0text",128)==null);
        check(PhoneChatUiPolicy.canChangeExecution(null,false));
        check(!PhoneChatUiPolicy.canChangeExecution("chat-a",false));
        check(!PhoneChatUiPolicy.canChangeExecution(null,true));
        check(PhoneChatUiPolicy.approvalAllowed(true,true,"a","a","a",false));
        check(!PhoneChatUiPolicy.approvalAllowed(false,true,"a","a","a",false));
        check(!PhoneChatUiPolicy.approvalAllowed(true,false,"a","a","a",false));
        check(!PhoneChatUiPolicy.approvalAllowed(true,true,"b","a","a",false));
        check(!PhoneChatUiPolicy.approvalAllowed(true,true,"a","a","a",true));
        check(!PhoneChatUiPolicy.approvalAllowed(true,true,"a",null,"a",false));
        check(PhoneChatUiPolicy.acceptsAuthCallback(false,8,8));
        check(!PhoneChatUiPolicy.acceptsAuthCallback(false,9,8));
        check(!PhoneChatUiPolicy.acceptsAuthCallback(true,8,8));
        check(PhoneChatUiPolicy.reportedUsage(null,null,null,null,null,null).isEmpty());
        check(PhoneChatUiPolicy.reportedUsage(0L,7L,null,null,null,null).equals("Input 0 · Output 7"));
        check(PhoneChatUiPolicy.reportedUsage(17L,13L,29L,5L,2L,3L).equals("Input 17 · Output 13 · Total 29 · Reasoning 5 · Cache read 2 · Cache write 3"));
        check(PhoneChatUiPolicy.reportedUsage(null,null,9223372036854775807L,null,null,null).equals("Total 9223372036854775807"));
        System.out.println("PhoneChatUiPolicy "+n+" checks passed");
    }
}
