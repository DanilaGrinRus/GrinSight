package org.grinsight.fly;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.SystemClock;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.view.accessibility.AccessibilityNodeInfo;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.UUID;
import java.util.function.BooleanSupplier;

/** Run only on an isolated API 29+ emulator. No external storage permission. */
public final class ExportCheck extends Instrumentation {
    private Path files;
    private ContentResolver resolver;
    private UiAutomation automation;
    private String stage = "start";

    @Override public void onCreate(Bundle args) { super.onCreate(args); start(); }

    @Override public void onStart() {
        Bundle report = new Bundle();
        try {
            files = getTargetContext().getFilesDir().toPath();
            resolver = getTargetContext().getContentResolver();
            automation = getUiAutomation();
            AccessibilityServiceInfo info = automation.getServiceInfo();
            info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS;
            automation.setServiceInfo(info);
            ExportActivity first = (ExportActivity) startActivitySync(
                    new Intent(getTargetContext(), ExportActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            waitFor(() -> ExportActivity.front == first);
            stage = "real DocumentsUI save";
            ask(first, "qa-" + UUID.randomUUID().toString().replace("-", "") + ".txt", "original");
            waitFor(() -> clickSave(automation.getRootInActiveWindow(), first.picker));
            expect("saved");
            Intent saved = first.document;
            require(saved != null && saved.getData() != null);
            Uri target = saved.getData();
            try {
                verify(target, "original");
                stage = "recreate while awaiting document";
                first.hold = true;
                int old = ask(first, "qa-interrupted.txt", "discard");
                runOnMainSync(first::recreate);
                waitFor(() -> ExportActivity.front != null && ExportActivity.front != first);
                ExportActivity restored = ExportActivity.front;
                expect("failed");

                stage = "late save and cancel do not touch a new export";
                restored.hold = true;
                int current = ask(restored, "qa-cancel.txt", "new");
                require(current != old);
                runOnMainSync(() -> {
                    first.onActivityResult(old, Activity.RESULT_OK, saved);
                    restored.onActivityResult(old, Activity.RESULT_OK, saved);
                    restored.onActivityResult(old, Activity.RESULT_CANCELED, null);
                });
                verify(target, "original");
                require(!Files.exists(files.resolve("export-result")));
                require(read("export-content").equals("new"));
                stage = "cancel";
                runOnMainSync(() -> restored.onActivityResult(current, Activity.RESULT_CANCELED, null));
                expect("cancelled");
                stage = "repeat log exports";
                for (int i = 0; i < 2; i++) log("diagnostic-" + i);
                runOnMainSync(restored::finish);
            } finally {
                require(DocumentsContract.deleteDocument(resolver, target));
            }
            report.putString("export_check", "PASS saved recreate stale cancel logs=2");
            finish(Activity.RESULT_OK, report);
        } catch (Throwable failure) {
            report.putString("export_check", "FAIL " + stage + " " + failure.getClass().getSimpleName());
            finish(Activity.RESULT_CANCELED, report);
        }
    }

    private static boolean clickSave(AccessibilityNodeInfo node, String picker) {
        if (node == null || !picker.contentEquals(String.valueOf(node.getPackageName()))) return false;
        String id = node.getViewIdResourceName();
        String label = String.valueOf(node.getText()).trim();
        if (node.isClickable() && node.isEnabled() && ("android:id/button1".equals(id)
                || "Save".equalsIgnoreCase(label) || "Сохранить".equalsIgnoreCase(label))) {
            return node.performAction(AccessibilityNodeInfo.ACTION_CLICK);
        }
        for (int i = 0; i < node.getChildCount(); i++) if (clickSave(node.getChild(i), picker)) return true;
        return false;
    }

    private static void require(boolean ok) { if (!ok) throw new AssertionError(); }

    private static void waitFor(BooleanSupplier condition) {
        long end = SystemClock.elapsedRealtime() + 15000;
        while (!condition.getAsBoolean()) {
            require(SystemClock.elapsedRealtime() < end);
            SystemClock.sleep(75);
        }
    }

    private String read(String file) throws Exception {
        return new String(Files.readAllBytes(files.resolve(file)), StandardCharsets.US_ASCII);
    }

    private void submit(String name, String text) throws Exception {
        for (String slot : new String[]{"export-content", "export-request", "export-result"}) {
            require(!Files.exists(files.resolve(slot)));
        }
        Files.write(files.resolve("export-content"), text.getBytes(StandardCharsets.US_ASCII));
        Path request = Files.write(files.resolve("request.tmp"), (name + "\ntext/plain\n").getBytes(StandardCharsets.US_ASCII));
        Files.move(request, files.resolve("export-request"), StandardCopyOption.ATOMIC_MOVE);
    }

    private int ask(ExportActivity activity, String name, String text) throws Exception {
        int previous = activity.request;
        submit(name, text);
        waitFor(() -> activity.request != previous);
        return activity.request;
    }

    private String result() throws Exception {
        Path result = files.resolve("export-result");
        waitFor(() -> Files.exists(result));
        require(!Files.exists(files.resolve("export-content")) && !Files.exists(files.resolve("export-request")));
        String value = read("export-result");
        Files.delete(result);
        return value;
    }

    private void expect(String value) throws Exception { require(value.equals(result())); }

    private void verify(Uri uri, String expected) throws Exception {
        try (InputStream stream = resolver.openInputStream(uri)) {
            for (byte b : expected.getBytes(StandardCharsets.US_ASCII)) require(stream.read() == b);
            require(stream.read() == -1);
        }
    }

    private void log(String text) throws Exception {
        submit("grinsight-network.txt", text);
        String name = result();
        require(name.matches("grinsight-network-[0-9]+\\.txt"));
        Uri collection = MediaStore.Downloads.EXTERNAL_CONTENT_URI;
        try (Cursor c = resolver.query(collection, new String[]{MediaStore.MediaColumns._ID},
                MediaStore.MediaColumns.DISPLAY_NAME + "=?", new String[]{name}, null)) {
            require(c != null && c.getCount() == 1 && c.moveToFirst());
            Uri uri = ContentUris.withAppendedId(collection, c.getLong(0));
            verify(uri, text);
            require(resolver.delete(uri, null, null) == 1);
        }
    }
}
