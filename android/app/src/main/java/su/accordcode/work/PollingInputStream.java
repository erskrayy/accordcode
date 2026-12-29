package su.accordcode.work;

import java.io.*;
import java.net.SocketTimeoutException;

/** Wait for descriptor readability before consuming a byte. A timeout is
 * explicit; arbitrary IOException from the underlying read is never ignored. */
final class PollingInputStream extends InputStream {
    interface Readiness {boolean await()throws IOException;}
    private final InputStream source;
    private final Readiness gate;
    PollingInputStream(InputStream source,Readiness gate){this.source=source;this.gate=gate;}
    @Override public int read()throws IOException{
        if(!gate.await())throw new SocketTimeoutException("Socket readiness timeout");
        return source.read();
    }
    @Override public int read(byte[] b,int off,int len)throws IOException{
        if(len==0)return 0;
        if(!gate.await())throw new SocketTimeoutException("Socket readiness timeout");
        return source.read(b,off,len);
    }
    @Override public void close()throws IOException{source.close();}
}
