package dev.nori.tools;

import android.app.UiAutomation;
import android.graphics.Rect;
import android.os.HandlerThread;
import android.util.Xml;
import android.view.accessibility.AccessibilityNodeInfo;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.lang.reflect.Constructor;
import java.util.concurrent.Semaphore;
import java.util.concurrent.TimeUnit;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import org.xmlpull.v1.XmlSerializer;

/** Accessibility snapshot without uiautomator's idle wait on an updating player. */
public final class UiDump {
    private static AccessibilityNodeInfo find(AccessibilityNodeInfo n, String attribute, String value, int[] remaining) {
        CharSequence label = attribute.equals("text") ? n.getText() : n.getContentDescription();
        if (n.isVisibleToUser() && label != null && value.contentEquals(label) && --remaining[0] == 0) return n;
        for (int i = 0; i < n.getChildCount(); i++) {
            AccessibilityNodeInfo child = n.getChild(i);
            if (child == null || !child.isVisibleToUser()) continue;
            AccessibilityNodeInfo found = find(child, attribute, value, remaining);
            if (found != null) return found;
        }
        return null;
    }

    private static AccessibilityNodeInfo focusedField(AccessibilityNodeInfo n) {
        if (n.isFocused() && n.isEditable()) return n;
        for (int i = 0; i < n.getChildCount(); i++) {
            AccessibilityNodeInfo child = n.getChild(i);
            if (child == null) continue;
            AccessibilityNodeInfo found = focusedField(child);
            if (found != null) return found;
        }
        return null;
    }

    private static void node(XmlSerializer xml, AccessibilityNodeInfo n, int index) throws Exception {
        xml.startTag(null, "node");
        xml.attribute(null, "index", Integer.toString(index));
        xml.attribute(null, "text", n.getText() == null ? "" : n.getText().toString());
        xml.attribute(null, "content-desc", n.getContentDescription() == null ? "" : n.getContentDescription().toString());
        xml.attribute(null, "resource-id", n.getViewIdResourceName() == null ? "" : n.getViewIdResourceName());
        xml.attribute(null, "class", n.getClassName() == null ? "" : n.getClassName().toString());
        xml.attribute(null, "package", n.getPackageName() == null ? "" : n.getPackageName().toString());
        xml.attribute(null, "clickable", Boolean.toString(n.isClickable()));
        xml.attribute(null, "enabled", Boolean.toString(n.isEnabled()));
        xml.attribute(null, "selected", Boolean.toString(n.isSelected()));
        xml.attribute(null, "focused", Boolean.toString(n.isFocused()));
        Rect bounds = new Rect();
        n.getBoundsInScreen(bounds);
        xml.attribute(null, "bounds", bounds.toShortString());
        for (int i = 0; i < n.getChildCount(); i++) {
            AccessibilityNodeInfo child = n.getChild(i);
            if (child != null && child.isVisibleToUser()) node(xml, child, i);
        }
        xml.endTag(null, "node");
    }

    private static boolean run(UiAutomation automation, Semaphore changed, String[] args) throws Exception {
        if (android.os.Build.VERSION.SDK_INT >= 29) {
            // Read the active window after Android finishes its window transitions.
            UiAutomation.class.getMethod("syncInputTransactions").invoke(automation);
        }
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
        AccessibilityNodeInfo root;
        while ((root = automation.getRootInActiveWindow()) == null) {
            long left = deadline - System.nanoTime();
            if (left <= 0 || !changed.tryAcquire(left, TimeUnit.NANOSECONDS)) {
                System.err.println("no active accessibility window");
                return false;
            }
        }
        if (args.length == 4 && (args[0].equals("click") || args[0].equals("long-click"))) {
            boolean hold = args[0].equals("long-click");
            String value = new String(Base64.getDecoder().decode(args[2]), StandardCharsets.UTF_8);
            AccessibilityNodeInfo target = find(root, args[1], value, new int[] {Integer.parseInt(args[3])});
            while (target != null && !(hold ? target.isLongClickable() : target.isClickable())) target = target.getParent();
            int action = hold ? AccessibilityNodeInfo.ACTION_LONG_CLICK : AccessibilityNodeInfo.ACTION_CLICK;
            if (target == null || !target.isEnabled() || !target.performAction(action)) {
                System.err.println("no enabled click action for " + value);
                return false;
            }
            System.out.println("clicked");
            return true;
        }
        if (args.length == 1 && args[0].equals("ime-enter")) {
            // The keyboard's action key (Search, Done) on the focused field: `input keyevent` sends a
            // hardware Enter, which a Compose field does not take as its action.
            AccessibilityNodeInfo field = focusedField(root);
            if (field == null || !field.performAction(android.R.id.accessibilityActionImeEnter)) {
                System.err.println("no focused text field takes the keyboard's action");
                return false;
            }
            System.out.println("entered");
            return true;
        }
        if (args.length == 2 && args[0].equals("set-text")) {
            // The field's own SetText, as a test framework's replaceText: nori's Compose text fields
            // drop some of the keys `input keyevent` sends in one burst.
            String value = new String(Base64.getDecoder().decode(args[1]), StandardCharsets.UTF_8);
            AccessibilityNodeInfo field = focusedField(root);
            android.os.Bundle text = new android.os.Bundle();
            text.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, value);
            if (field == null || !field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, text)) {
                System.err.println("no focused text field takes " + value);
                return false;
            }
            System.out.println("set");
            return true;
        }
        XmlSerializer xml = Xml.newSerializer();
        xml.setOutput(System.out, "UTF-8");
        xml.startDocument("UTF-8", true);
        xml.startTag(null, "hierarchy");
        node(xml, root, 0);
        xml.endTag(null, "hierarchy");
        xml.endDocument();
        xml.flush();
        return true;
    }

    @SuppressWarnings("deprecation")
    public static void main(String[] args) throws Exception {
        android.os.Looper.prepareMainLooper();
        HandlerThread thread = new HandlerThread("nori-ui-dump");
        thread.start();
        Class<?> connectionType = Class.forName("android.app.IUiAutomationConnection");
        Object connection = Class.forName("android.app.UiAutomationConnection").getConstructor().newInstance();
        Constructor<UiAutomation> constructor = UiAutomation.class.getConstructor(android.os.Looper.class, connectionType);
        UiAutomation automation = constructor.newInstance(thread.getLooper(), connection);
        boolean connected = false;
        try {
            UiAutomation.class.getMethod("connect", int.class).invoke(automation, UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
            connected = true;
            Semaphore changed = new Semaphore(0);
            automation.setOnAccessibilityEventListener(event -> changed.release());
            android.accessibilityservice.AccessibilityServiceInfo info = automation.getServiceInfo();
            info.flags |= android.accessibilityservice.AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS;
            info.flags |= android.accessibilityservice.AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
            automation.setServiceInfo(info);
            if (args.length == 1 && args[0].equals("session")) {
                BufferedReader input = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
                java.io.PrintStream replies = System.out;
                String last = "";
                for (String line; (line = input.readLine()) != null; ) {
                    // Answer once the screen rests, as the script's next press can be lost on a sheet or page that
                    // still moves. A playing player never rests: a second at most.
                    try {
                        automation.waitForIdle(100, 1000);
                    } catch (java.util.concurrent.TimeoutException moving) {
                        // Answered as it is.
                    }
                    changed.drainPermits();
                    if (!automation.clearCache()) throw new IllegalStateException("stale accessibility cache");
                    String[] request = line.split(" ", 2);
                    if (request[0].equals(last)) continue;
                    last = request[0];
                    java.io.ByteArrayOutputStream reply = new java.io.ByteArrayOutputStream();
                    System.setOut(new java.io.PrintStream(reply, true, "UTF-8"));
                    run(automation, changed, request[1].split(" ", -1));
                    // Sent at once, between the caller's own number twice, so that it can tell its whole reply
                    // from an older or a cut one. XML can span lines. An empty one means the action failed.
                    replies.print(last + "\n");
                    reply.writeTo(replies);
                    replies.print("\n" + last);
                    replies.write(0);
                    replies.flush();
                }
            } else if (!run(automation, changed, args)) {
                System.exit(1);
            }
        } finally {
            try {
                if (connected) UiAutomation.class.getMethod("disconnect").invoke(automation);
            } finally {
                thread.quitSafely();
            }
        }
    }
}
