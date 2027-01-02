package su.accordcode.smoke;

import android.app.Instrumentation;
import android.app.UiAutomation;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.view.accessibility.AccessibilityNodeInfo;

// Self-instrument the test package so the release app keeps its original signature.
public final class NavigationSmoke extends Instrumentation {
    private UiAutomation ui;

    @Override public void onCreate(Bundle args) { start(); }

    private AccessibilityNodeInfo await(String label) {
        long deadline = SystemClock.elapsedRealtime() + 10000;
        do {
            AccessibilityNodeInfo root = ui.getRootInActiveWindow();
            if (root != null && "su.accordcode.agent".contentEquals(root.getPackageName())) {
                for (AccessibilityNodeInfo node : root.findAccessibilityNodeInfosByText(label))
                    if (node.isVisibleToUser()) return node;
            }
            SystemClock.sleep(150);
        } while (SystemClock.elapsedRealtime() < deadline);
        throw new AssertionError("Missing " + label);
    }

    private void click(String label) {
        AccessibilityNodeInfo node = await(label);
        while (node != null && !node.isClickable()) node = node.getParent();
        if (node == null || !node.performAction(AccessibilityNodeInfo.ACTION_CLICK))
            throw new AssertionError("Cannot click " + label);
    }

    @Override public void onStart() {
        Bundle output = new Bundle();
        try {
            ui = getUiAutomation();
            try (ParcelFileDescriptor.AutoCloseInputStream input = new ParcelFileDescriptor.AutoCloseInputStream(
                    ui.executeShellCommand("am start -W -n su.accordcode.agent/su.accordcode.work.MainActivity"))) {
                while (input.read() != -1) {}
            }
            await("Chats");
            click("Settings");
            await("Model providers");
            click("Model providers");
            await("Model providers");
            click("Add provider");
            click("API key · choose protocol");
            await("API provider");
            click("Select API protocol");
            click("Anthropic Messages");
            await("https://api.anthropic.com/v1");
            click("Cancel");
            await("Model providers");
            click("Add provider");
            click("Sign in with OpenRouter");
            await("Continue in browser");
            click("Cancel"); // No real provider authorization or network request.
            await("Model providers");
            click("Back");
            await("Chats");
            click("Settings");
            click("Execution locations");
            await("Pair with PC or VPS");
            click("This phone · Debian");
            await("Debian Linux");
            click("Close");
            await("Execution locations");
            click("Pair with PC or VPS");
            await("Pairing code");
            click("Cancel");
            await("Execution locations");
            click("Back");
            await("Settings");
            click("Close");
            await("Chats");
            output.putString("result", "navigation passed");
            finish(-1, output);
        } catch (Exception | AssertionError e) {
            output.putString("error", e.toString());
            finish(0, output);
        }
    }
}
