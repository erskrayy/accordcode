package su.accordcode.work;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Collections;

public final class QmpTest {
    private static int count;
    private static void check(boolean ok, String message) {
        count++;
        if (!ok) throw new AssertionError(message);
    }
    private static final String HELLO="{\"QMP\":{\"version\":{}}}\r\n";
    private static final String OK="{\"return\":{}}\r\n";

    private static ByteArrayOutputStream powerdown(String input) throws Exception {
        ByteArrayOutputStream out=new ByteArrayOutputStream();
        QmpProtocol.powerdown(new ByteArrayInputStream(input.getBytes(StandardCharsets.UTF_8)),out);
        return out;
    }

    private static void reject(String input, String why) throws Exception {
        try {powerdown(input);throw new AssertionError("accepted "+why);}
        catch(IOException expected){count++;}
    }

    public static void main(String[] args) throws Exception {
        String actual=powerdown(HELLO+OK+"{\"event\":\"POWERDOWN\"}\n"+OK).toString("UTF-8");
        check(actual.equals("{\"execute\":\"qmp_capabilities\"}\n{\"execute\":\"system_powerdown\"}\n"),"graceful commands only");
        reject("{\"untrusted\":true}\n"+OK+OK,"invalid greeting");
        reject(HELLO+"{\"error\":{}}\n","command error");
        reject(HELLO+OK,"missing shutdown reply");
        reject(HELLO+OK+String.join("",Collections.nCopies(16400,"x"))+"\n","oversize reply");
        reject(HELLO+String.join("",Collections.nCopies(12,"{\"event\":\"STOP\"}\n")),"unbounded QMP events");
        System.out.println("ANDROID_QMP_TEST_OK "+count);
    }
}
