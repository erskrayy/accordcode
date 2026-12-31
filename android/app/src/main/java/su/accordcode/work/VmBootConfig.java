package su.accordcode.work;

import java.io.File;
import java.util.*;

/** A conservative ARMv8-A machine for the packaged Android/Bionic QEMU TCG.
 * The genericcloud disk is booted by UEFI/GRUB. -append/earlycon would only
 * apply with a separate matched kernel+initramfs, which this APK does not ship.
 */
final class VmBootConfig {
    static final String COMPAT_CPU="cortex-a72";
    static final String MACHINE="virt,gic-version=2";
    static final String ACCEL="tcg,thread=multi,split-wx=on";
    static String[] args(File data,File disk,File seed,File socket,File qmpSocket,int memory,boolean legacy){
        if(memory<768||memory>6144)throw new IllegalArgumentException("invalid VM RAM");
        return new String[]{
            "-machine",legacy?"virt":MACHINE,"-accel",legacy?"tcg,split-wx=on":ACCEL,
            "-cpu",legacy?"max":COMPAT_CPU,"-smp","2","-m",Integer.toString(memory),
            "-nodefaults","-display","none","-no-reboot","-L",data.getAbsolutePath(),
            "-bios",new File(data,"edk2-aarch64-code.fd").getAbsolutePath(),
            // QEMU keyval strings escape a literal comma by doubling it.
            "-drive","if=none,format=qcow2,id=root,file="+keyval(disk),"-device",legacy?"virtio-blk-device,drive=root":"virtio-blk-device,drive=root,bootindex=1",
            "-drive","if=none,format=raw,readonly=on,id=seed,file="+keyval(seed),"-device","virtio-blk-device,drive=seed",
            "-netdev","user,id=n0,hostfwd=tcp:127.0.0.1:8787-:8788","-device","virtio-net-device,netdev=n0",
            "-chardev","socket,id=bootstrap,path="+keyval(socket)+",server=on,wait=off","-device","virtio-serial-device",
            "-device","virtserialport,chardev=bootstrap,name=accordcode.bootstrap",
            // PL011 UART (ttyAMA0) is distinct from the credential-bearing private virtio port.
            "-serial","stdio","-monitor","none","-qmp","unix:"+keyval(qmpSocket)+",server=on,wait=off"
        };
    }
    private static String keyval(File f){return f.getAbsolutePath().replace(",",",,");}
}
