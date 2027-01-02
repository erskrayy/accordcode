package su.accordcode.work;

public final class MobileUiPolicyTest {
    static int checks;
    static void check(boolean actual){if(!actual)throw new AssertionError("mobile UI policy #"+(checks+1));checks++;}
    public static void main(String[] args){
        check(MobileUiPolicy.contentInset(360,760,16)==16);
        check(MobileUiPolicy.contentInset(720,760,16)==16);
        check(MobileUiPolicy.contentInset(1200,760,16)==220);
        check(MobileUiPolicy.contentInset(800,760,16)==20);
        check(MobileUiPolicy.acceptAccent(0xff9bcbff,0xff111315,0xff10283f));
        check(MobileUiPolicy.acceptAccent(0xff265e90,0xfff6f8fa,0xffffffff));
        check(!MobileUiPolicy.acceptAccent(0xff22262b,0xff111315,0xff10283f));
        check(!MobileUiPolicy.acceptAccent(0x009bcbff,0xff111315,0xff10283f));
        check(!MobileUiPolicy.acceptAccent(0xffe7ebf0,0xfff6f8fa,0xffffffff));
        check(MobileUiPolicy.sheetHeight(200,280)==200);
        check(MobileUiPolicy.sheetHeight(400,280)==344);
        check(MobileUiPolicy.sheetHeight(0,280)==0);
        check(MobileUiPolicy.sheetHeight(300,280)==280);
        check(MobileUiPolicy.dialogWidth(430,30,20,680)==380);
        check(MobileUiPolicy.dialogWidth(1200,0,40,680)==680);
        check(MobileUiPolicy.dialogWidth(0,30,10,680)==0);
        check(MobileUiPolicy.sheetHeight(840-40-480,280)==280);
        // AccordCode compact palette remains legible in both modes. Actual accent
        // is independently contrast-gated when system color is enabled.
        for(int[] pair : new int[][]{
            {0xffe4e8ec,0xff111315},{0xffa2aab4,0xff191c20},{0xffa2aab4,0xff22262b},
            {0xff9bcbff,0xff111315},{0xff17212b,0xfff6f8fa},{0xff5d6874,0xffffffff},
            {0xff5d6874,0xffe7ebf0},{0xff265e90,0xffffffff}
        })check(MobileUiPolicy.contrast(pair[0],pair[1])>=4.5);
        check(MobileUiPolicy.acceptAccent(0xff9bcbff,0xff111315,0xff10283f));
        check(MobileUiPolicy.acceptAccent(0xff265e90,0xfff6f8fa,0xffffffff));
        System.out.println("Mobile UI policy checks: "+checks);
    }
}
