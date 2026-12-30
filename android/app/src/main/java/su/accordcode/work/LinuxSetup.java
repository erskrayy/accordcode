package su.accordcode.work;

/** Fixed setup program. Never interpolate user, model, WebView or network data. */
final class LinuxSetup {
    static final String PACKAGE = "com.termux";
    static final String PERMISSION = "com.termux.permission.RUN_COMMAND";
    static final String INSTALL_PAGE = "https://github.com/termux/termux-app#installation";
    static final String COMMAND = "set -o pipefail; pkg install -y curl && curl --proto '=https' --proto-redir '=https' -fsSL https://raw.githubusercontent.com/erskrayy/accordcode/1.0.1/mobile-linux/bootstrap.sh | ACCORDCODE_ANDROID_TAG=1.0.1 bash -s -- --setup-and-start";
    static final String BASH = "/data/data/com.termux/files/usr/bin/bash";
    static final String HOME = "/data/data/com.termux/files/home";
    private LinuxSetup() {}
    static String[] arguments() { return new String[]{"-c", COMMAND}; }
}
