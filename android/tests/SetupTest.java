package su.accordcode.work;

public final class SetupTest {
    static int checks;
    private static void ok(boolean condition) {
        checks++;
        if (!condition) throw new AssertionError("check " + checks);
    }
    private static void rejected(Runnable action) {
        try { action.run(); } catch (IllegalArgumentException expected) { checks++;return; }
        throw new AssertionError("expected rejection");
    }
    public static void main(String[] args) {
        ok(ConnectionPolicy.address(ConnectionPolicy.LOCAL_ORIGIN,false).local);
        ok(ConnectionPolicy.address("https://127.0.0.1:8787",false).local);
        ok(ConnectionPolicy.address("https://example.org",true).origin.equals("https://example.org"));
        rejected(()->ConnectionPolicy.address("https://example.org",false));
        rejected(()->ConnectionPolicy.address("http://192.168.1.9:8787",true));
        rejected(()->ConnectionPolicy.address("http://127.0.0.1.evil.test",false));
        ok(ConnectionPolicy.pairingCode("  AB0123cd ").equals("ab0123cd"));
        ok(ConnectionPolicy.pairingCode("12345678").equals("12345678"));
        rejected(()->ConnectionPolicy.pairingCode(null));
        rejected(()->ConnectionPolicy.pairingCode(""));
        rejected(()->ConnectionPolicy.pairingCode("aabbcc"));
        rejected(()->ConnectionPolicy.pairingCode("aabbccdd1"));
        rejected(()->ConnectionPolicy.pairingCode("zz000011"));
        rejected(()->ConnectionPolicy.pairingCode("ab cd ef"));
        rejected(()->ConnectionPolicy.pairingCode("aabbccdd\nnext"));
        Endpoint phone=Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN),remote=Endpoint.parse("https://example.org");
        ok(!ConnectionPolicy.paired(phone.origin,"admin"));
        ok(ConnectionPolicy.paired(phone.origin,"device"));
        ok(ConnectionPolicy.paired("https://127.0.0.1.evil.test","admin"));
        ok(ConnectionPolicy.paired("broken address",""));
        ok(ConnectionPolicy.supportsRole(false,phone,"admin"));
        ok(ConnectionPolicy.supportsRole(false,phone,"device"));
        ok(!ConnectionPolicy.supportsRole(true,phone,"admin"));
        ok(ConnectionPolicy.supportsRole(true,phone,"device"));
        ok(!ConnectionPolicy.supportsRole(false,remote,"admin"));
        ok(ConnectionPolicy.supportsRole(true,remote,"device"));
        ok(!ConnectionPolicy.supportsRole(true,remote,""));
        ok(!ConnectionPolicy.supportsRole(true,remote,"unknown"));
        ok(LinuxSetup.PACKAGE.equals("com.termux"));
        ok(LinuxSetup.PERMISSION.equals("com.termux.permission.RUN_COMMAND"));
        ok(LinuxSetup.BASH.equals("/data/data/com.termux/files/usr/bin/bash"));
        ok(LinuxSetup.HOME.equals("/data/data/com.termux/files/home"));
        ok(LinuxSetup.INSTALL_PAGE.equals("https://github.com/termux/termux-app#installation"));
        ok(LinuxSetup.COMMAND.contains("set -o pipefail;"));
        ok(LinuxSetup.COMMAND.contains("curl --proto '=https' --proto-redir '=https' -fsSL"));
        ok(LinuxSetup.COMMAND.contains("https://raw.githubusercontent.com/erskrayy/accordcode/0.0.1/mobile-linux/bootstrap.sh"));
        ok(LinuxSetup.COMMAND.endsWith("ACCORDCODE_ANDROID_TAG=0.0.1 bash -s -- --setup-and-start"));
        ok(LinuxSetup.arguments().length==2 && LinuxSetup.arguments()[0].equals("-c") && LinuxSetup.arguments()[1].equals(LinuxSetup.COMMAND));
        String[] mutable=LinuxSetup.arguments();mutable[1]="danger";
        ok(LinuxSetup.arguments()[1].equals(LinuxSetup.COMMAND));
        System.out.println("ANDROID_SETUP_TEST_OK "+checks);
    }
}
