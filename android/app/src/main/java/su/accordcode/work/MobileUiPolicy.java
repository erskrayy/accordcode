package su.accordcode.work;

/** Native UI geometry and safe optional system accent. No Android dependencies. */
final class MobileUiPolicy {
    private MobileUiPolicy(){}
    static int contentInset(int available,int maximum,int minimum){
        return Math.max(minimum,(available-maximum)/2);
    }
    static int dialogWidth(int window,int left,int right,int max){
        return Math.max(0,Math.min(max,window-left-right));
    }
    static int sheetHeight(int available,int minimum){
        if(available<=0)return 0;
        return Math.min(available,Math.max(minimum,(int)(available*.86f)));
    }
    private static double channel(int c){double v=c/255.0;return v<=0.04045?v/12.92:Math.pow((v+0.055)/1.055,2.4);}
    private static double luminance(int c){return 0.2126*channel((c>>16)&255)+0.7152*channel((c>>8)&255)+0.0722*channel(c&255);}
    static double contrast(int a,int b){double x=luminance(a),y=luminance(b);return (Math.max(x,y)+0.05)/(Math.min(x,y)+0.05);}
    static boolean acceptAccent(int candidate,int bg,int onAccent){
        return (candidate>>>24)==255 && contrast(candidate,bg)>=4.5 && contrast(candidate,onAccent)>=4.5;
    }
}
