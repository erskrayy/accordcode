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
            await("Workspaces");
            click("+ Add");
            click("Pair with PC or VPS");
            await("Pairing code");
            click("Cancel");
            await("Workspaces");
            output.putString("result", "navigation passed");
            finish(-1, output);
        } catch (Exception | AssertionError e) {
            output.putString("error", e.toString());
            finish(0, output);
        }
    }
}
