package su.accordcode.work;

import android.net.LocalSocket;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.system.StructPollfd;
import java.io.*;

/** Android LocalSocket's native recvmsg uses jniThrowIOException(errno):
 * SO_RCVTIMEO/EAGAIN may therefore throw plain IOException, not the Java
 * SocketTimeoutException expected by GuestProtocol. Poll explicitly instead.
 * Exactly one reader consumes this private descriptor. */
final class LocalSocketPoll {
    private LocalSocketPoll(){}
    static InputStream input(LocalSocket socket,int timeoutMs)throws IOException{return input(socket,timeoutMs,0);}
    static InputStream input(LocalSocket socket,int timeoutMs,int totalMs)throws IOException{
        final long deadline=totalMs>0?System.nanoTime()+totalMs*1000000L:0;
        socket.setSoTimeout(0); // never rely on LocalSocket's native EAGAIN translation
        InputStream source=socket.getInputStream();
        StructPollfd poll=new StructPollfd();poll.fd=socket.getFileDescriptor();
        poll.events=(short)(OsConstants.POLLIN|OsConstants.POLLHUP|OsConstants.POLLERR);
        StructPollfd[] fds={poll};
        return new PollingInputStream(source,()->{
            poll.revents=0;
            int remaining=timeoutMs;
            if(deadline!=0){
                long left=deadline-System.nanoTime();
                if(left<=0)throw new java.net.SocketTimeoutException("Local control handshake deadline");
                remaining=(int)Math.min(timeoutMs,Math.max(1,(left+999999)/1000000));
            }
            final int ready;
            try{ready=Os.poll(fds,remaining);}
            catch(ErrnoException e){
                if(e.errno==OsConstants.EINTR)return false;
                throw new IOException("Local guest descriptor poll failed.",e);
            }
            if(ready==0)return false;
            // POLLIN may coexist with HUP: drain readable final bytes first.
            if((poll.revents&OsConstants.POLLNVAL)!=0)throw new IOException("Local guest descriptor was closed.");
            if((poll.revents&(OsConstants.POLLIN|OsConstants.POLLHUP))!=0)return true;
            if((poll.revents&OsConstants.POLLERR)!=0)throw new IOException("Local guest socket reported an error.");
            return false;
        });
    }
}
