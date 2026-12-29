package su.accordcode.work;

import java.io.*;
import java.net.*;

/** Actionable, fixed stage labels; no filesystem paths, raw guest logs or
 * arbitrary exception text is included in the generic error report. */
final class LinuxFailure {
    enum Stage {
        RECOVER("previous VM shutdown","RECOVER"), STORAGE("storage preparation","STORAGE"),
        VERIFY_SEED("existing bootstrap verification","SEED_VERIFY"), DOWNLOAD_IMAGE("Debian image download","IMAGE_DOWNLOAD"),
        DOWNLOAD_PACKAGES("offline package download","PACKAGE_DOWNLOAD"), BUILD_SEED("bootstrap image assembly","SEED_BUILD"),
        COPY_DISK("virtual disk preparation","DISK_PREP"), START_QEMU("QEMU process startup","QEMU_START"),
        CONNECT_BOOTSTRAP("QEMU socket connection","SOCKET_CONNECT"), WAIT_GUEST("waiting for Debian guest","GUEST_WAIT"),
        SEND_CREDENTIALS("secure bootstrap handshake","HANDSHAKE"), WAIT_ENGINE("starting guest engine","ENGINE_WAIT"),
        HEALTH("authenticated engine check","HEALTH"), RUNNING("running Linux","VM_RUN");
        final String label,code;
        Stage(String label,String code){this.label=label;this.code=code;}
    }
    static String safe(Stage stage,Exception e){
        if(e instanceof UnknownHostException)return "Linux failed at "+stage.label+" ["+stage.code+"_DNS]: download server could not be resolved. Check Internet access and retry.";
        if(e instanceof SocketTimeoutException)return "Linux failed at "+stage.label+" ["+stage.code+"_TIMEOUT]: operation timed out. Retry; existing files are preserved.";
        String m=e.getMessage();
        // These prefixes are authored by the pinned downloader, seed validator,
        // guest fixed-code mapper and VM controller. Never display arbitrary
        // underlying errno text in the fallback.
        if(m!=null&&(m.startsWith("Download ")||m.startsWith("Missing trusted")||m.startsWith("Ambiguous artifact")||m.startsWith("Linux needs")||m.startsWith("Linux failed")||m.startsWith("Guest did not")||m.startsWith("Local port")||m.startsWith("Secure Linux keyring")))return m+" ["+stage.code+"]";
        String detail;
        String lower=m==null?"":m.toLowerCase(java.util.Locale.ROOT);
        if(lower.contains("no space left")||lower.contains("enospc")||lower.contains("disk quota"))
            detail="insufficient free storage";
        else if(lower.contains("permission denied")||lower.contains("eacces"))
            detail="Android denied a private file or executable operation";
        else if(lower.contains("exec format")||lower.contains("enoexec"))
            detail="the packaged QEMU executable could not run on this device";
        else if(e instanceof EOFException)detail="connection closed before the expected response";
        else if(e instanceof FileNotFoundException)detail="required private file could not be opened";
        else if(e instanceof IOException)detail=(stage==Stage.WAIT_GUEST||stage==Stage.WAIT_ENGINE||stage==Stage.SEND_CREDENTIALS)?"local guest communication interrupted":"I/O operation failed";
        else detail="unexpected setup error";
        return "Linux failed at "+stage.label+" ["+stage.code+"]: "+detail+". Retry; existing disk and projects are preserved.";
    }
}
