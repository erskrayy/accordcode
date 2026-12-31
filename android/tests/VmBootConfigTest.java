package su.accordcode.work;
import java.io.File;
import java.util.*;
public final class VmBootConfigTest {
    static int checks;
    static void ok(boolean x){checks++;if(!x)throw new AssertionError("check "+checks);}
    static String value(List<String> args,String key){return args.get(args.indexOf(key)+1);}
    public static void main(String[] a){
        File f=new File("/private/space,comma");
        List<String> args=Arrays.asList(VmBootConfig.args(f,f,f,f,f,1024,false));
        ok(value(args,"-cpu").equals("cortex-a72"));
        ok(value(args,"-machine").equals("virt,gic-version=2"));
        ok(value(args,"-accel").equals("tcg,thread=multi,split-wx=on"));
        ok(value(args,"-serial").equals("stdio"));
        ok(!args.contains("-kernel")&&!args.contains("-append")&&!args.contains("kvm"));
        ok(args.contains("virtio-blk-device,drive=root,bootindex=1"));
        ok(args.contains("virtserialport,chardev=bootstrap,name=accordcode.bootstrap"));
        ok(args.stream().anyMatch(x->x.contains("readonly=on,id=seed")));
        ok(args.stream().anyMatch(x->x.contains("space,,comma")));
        ok(value(args,"-m").equals("1024"));
        List<String> legacy=Arrays.asList(VmBootConfig.args(f,f,f,f,f,768,true));
        ok(value(legacy,"-cpu").equals("max"));
        try{VmBootConfig.args(f,f,f,f,f,512,false);throw new AssertionError();}catch(IllegalArgumentException expected){checks++;}
        System.out.println("VM_BOOT_CONFIG_TEST_OK "+checks);
    }
}
