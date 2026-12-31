package su.accordcode.work;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.Network;
import android.os.Build;
import android.os.CancellationSignal;
import java.io.IOException;
import java.net.*;
import java.util.Arrays;
import java.util.Set;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicBoolean;

/** Bounded, local-only DNS relay. The private QEMU guest reaches loopback via
 * 10.0.2.2. Queries use Android's active network and its configured resolver
 * (including VPN/Private DNS policy), never an alternate public resolver. */
final class AndroidDnsRelay implements AutoCloseable {
    static final int PORT=15353;
    private static final byte[] PROBE="ACCORD-DNS-PROBE-v1".getBytes(java.nio.charset.StandardCharsets.US_ASCII);
    private static final byte[] READY="ACCORD-DNS-READY-v1".getBytes(java.nio.charset.StandardCharsets.US_ASCII);
    private static final int MAX_PACKET=DnsRelayPolicy.MAX_PACKET, MAX_PENDING=16;
    private final DatagramSocket socket;
    private final ConnectivityManager networkManager;
    private final ScheduledThreadPoolExecutor callbacks=new ScheduledThreadPoolExecutor(1);
    private final Semaphore slots=new Semaphore(MAX_PENDING);
    private final Set<CancellationSignal> pending=ConcurrentHashMap.newKeySet();
    private final AtomicBoolean closed=new AtomicBoolean(false);
    private AndroidDnsRelay(Context context)throws IOException{
        callbacks.setRemoveOnCancelPolicy(true);
        networkManager=context.getSystemService(ConnectivityManager.class);
        if(networkManager==null)throw new IOException("Network manager unavailable");
        socket=new DatagramSocket(null);
        try{socket.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"),PORT));socket.setSoTimeout(500);}
        catch(IOException exc){socket.close();throw exc;}
        Thread worker=new Thread(this::receive,"accord-dns-relay");worker.setDaemon(true);worker.start();
    }
    static AndroidDnsRelay tryStart(Context context){
        if(Build.VERSION.SDK_INT<29)return null;
        try{return new AndroidDnsRelay(context);}
        catch(IOException|RuntimeException|LinkageError ignored){return null;}
    }
    static boolean validQuery(byte[] b){return DnsRelayPolicy.validQuery(b);}
    private void receive(){
        byte[] buffer=new byte[MAX_PACKET+1];
        while(!closed.get()){
            try{
                DatagramPacket p=new DatagramPacket(buffer,buffer.length);socket.receive(p);
                if(!p.getAddress().isLoopbackAddress()||p.getLength()>MAX_PACKET)continue;
                byte[] query=Arrays.copyOf(p.getData(),p.getLength());
                InetSocketAddress from=new InetSocketAddress(p.getAddress(),p.getPort());
                // The relay is available even if the device has no active
                // network at boot; every query observes the current network.
                if(Arrays.equals(query,PROBE)){reply(READY,from);continue;}
                if(!validQuery(query))continue;
                Network network=networkManager.getActiveNetwork();
                if(network==null||!slots.tryAcquire()){failQuery(query,from);continue;}
                CancellationSignal signal=new CancellationSignal();pending.add(signal);
                ScheduledFuture<?> timeout=null;
                try{
                    timeout=callbacks.schedule(()->{
                        if(pending.remove(signal)){
                            signal.cancel();slots.release();failQuery(query,from);
                        }
                    },8,TimeUnit.SECONDS);
                    ScheduledFuture<?> timer=timeout;
                    Api29.query(network,query,callbacks,signal,(answer)->{
                        if(!pending.remove(signal))return;
                        timer.cancel(false);slots.release();
                        if(answer!=null&&answer.length>=12&&answer.length<=MAX_PACKET&&(answer[2]&128)!=0){
                            answer=answer.clone();answer[0]=query[0];answer[1]=query[1];reply(answer,from);
                        }else failQuery(query,from);
                    });
                }
                catch(RuntimeException|LinkageError failure){
                    if(timeout!=null)timeout.cancel(false);
                    if(pending.remove(signal)){slots.release();failQuery(query,from);}
                }
            }catch(SocketTimeoutException ignored){}
            catch(IOException|RuntimeException ignored){if(closed.get())return;}
        }
    }
    private void failQuery(byte[] query,InetSocketAddress to){
        byte[] answer=DnsRelayPolicy.temporaryFailure(query);if(answer!=null)reply(answer,to);
    }
    private void reply(byte[] answer,InetSocketAddress to){
        if(closed.get())return;
        try{socket.send(new DatagramPacket(answer,answer.length,to));}catch(IOException ignored){}
    }
    @Override public void close(){
        if(!closed.compareAndSet(false,true))return;
        socket.close();
        for(CancellationSignal signal:pending)signal.cancel();
        pending.clear();callbacks.shutdownNow();
    }
    private interface Result {void done(byte[] answer);}
    /** API-specific reference is isolated so Android 8/9 retain existing DNS. */
    private static final class Api29 {
        static void query(Network network,byte[] query,Executor executor,CancellationSignal signal,Result result){
            android.net.DnsResolver.getInstance().rawQuery(network,query,0,executor,signal,new android.net.DnsResolver.Callback<byte[]>(){
                @Override public void onAnswer(byte[] answer,int rcode){result.done(answer);}
                @Override public void onError(android.net.DnsResolver.DnsException error){result.done(null);}
            });
        }
    }
}
