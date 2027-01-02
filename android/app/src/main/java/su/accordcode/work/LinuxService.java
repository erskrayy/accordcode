package su.accordcode.work;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;
import android.os.Handler;
import android.os.Looper;

/** User-initiated, visible VM service; never started at device boot. */
public final class LinuxService extends Service {
    static final String OPEN_WORKSPACE="su.accordcode.work.OPEN_LINUX";
    static final String AUTO_START="su.accordcode.work.AUTO_START_LINUX";
    private static final int NOTIFICATION=8787;
    private static final String CHANNEL="accordcode-linux";
    private final Handler handler=new Handler(Looper.getMainLooper());
    private EmbeddedLinux vm;
    private final Runnable ticker=new Runnable(){public void run(){
        if(vm!=null&&(vm.busy||vm.ready||vm.stopping)){
            vm.checkStartupDeadline();
            LinuxServicePolicy.optionalNotification(()->{
                NotificationManager manager=getSystemService(NotificationManager.class);
                if(manager!=null)manager.notify(NOTIFICATION,notification());
            });
            handler.postDelayed(this,1000);
        }
    }};
    @Override public void onCreate(){
        super.onCreate();vm=EmbeddedLinux.get(this);
        LinuxServicePolicy.optionalNotification(this::ensureChannel);
    }
    private void ensureChannel(){
        NotificationManager manager=getSystemService(NotificationManager.class);
        if(manager==null)throw new IllegalStateException("Notification service unavailable");
        manager.createNotificationChannel(new NotificationChannel(CHANNEL,"AccordCode Linux",NotificationManager.IMPORTANCE_LOW));
    }
    private Notification notification(){
        PendingIntent open=PendingIntent.getActivity(this,10,new Intent(this,MainActivity.class).setAction(OPEN_WORKSPACE).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP|Intent.FLAG_ACTIVITY_SINGLE_TOP),PendingIntent.FLAG_UPDATE_CURRENT|PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop=PendingIntent.getService(this,11,new Intent(this,LinuxService.class).setAction("stop"),PendingIntent.FLAG_UPDATE_CURRENT|PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder b=new Notification.Builder(this,CHANNEL).setSmallIcon(R.drawable.ic_linux_status).setContentTitle("AccordCode Linux")
            .setContentText(vm.displayStatus()).setStyle(new Notification.BigTextStyle().bigText(vm.displayStatus())).setContentIntent(open).setOngoing(true).setOnlyAlertOnce(true).setCategory(Notification.CATEGORY_SERVICE).addAction(new Notification.Action.Builder(null,"Stop Linux",stop).build());
        if(vm.busy||vm.stopping)b.setProgress(100,Math.max(0,vm.percent),vm.percent<0);
        return b.build();
    }
    @Override public int onStartCommand(Intent intent,int flags,int startId){
        if(intent!=null&&"stop".equals(intent.getAction())){
            if(vm.busy||vm.ready||vm.stopping)new Thread(()->vm.stop(),"linux-stop").start();else stopSelf();
            return START_NOT_STICKY;
        }
        // Even a stale automatic intent must complete Android's foreground
        // service promotion contract before dropping it. No worker starts
        // unless the local installed/authorized guard still passes.
        if(!LinuxServicePolicy.promote(()->{ensureChannel();startForeground(NOTIFICATION,notification());})){
            vm.foregroundStartRefused();
            stopSelf();
            return START_NOT_STICKY;
        }
        if(intent!=null&&AUTO_START.equals(intent.getAction())&&!vm.canAutoStart()){
            if(!vm.busy&&!vm.ready&&!vm.stopping)stopSelf();
            return START_NOT_STICKY;
        }
        if(!vm.busy&&!vm.ready&&!vm.start(()->handler.post(()->{if(!vm.busy&&!vm.ready&&!vm.stopping)stopSelf();}))){stopSelf();return START_NOT_STICKY;}
        handler.removeCallbacks(ticker);handler.post(ticker);return START_NOT_STICKY;
    }
    @Override public void onDestroy(){
        handler.removeCallbacksAndMessages(null);
        LinuxServicePolicy.optionalNotification(()->stopForeground(STOP_FOREGROUND_REMOVE));
        LinuxServicePolicy.optionalNotification(()->{
            NotificationManager manager=getSystemService(NotificationManager.class);
            if(manager!=null)manager.cancel(NOTIFICATION);
        });
        if(vm!=null&&(vm.busy||vm.ready||vm.stopping))new Thread(()->vm.stopFromServiceDestroy(),"linux-destroy").start();
        super.onDestroy();
    }
    @Override public IBinder onBind(Intent i){return null;}
}
