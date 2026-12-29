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

    private boolean cameraOnly;
    private boolean copiesOnly;

    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        cameraOnly = args != null && "1".equals(args.getString("camera"));
        copiesOnly = args != null && "1".equals(args.getString("copies"));
        start();
    }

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
            if (copiesOnly) {
                checkCopies(first);
                report.putString("export_check", "PASS copies: chosen folder, two copies, foreign file, folder gone, stopped");
                finish(Activity.RESULT_OK, report);
                return;
            }
            if (cameraOnly) {
                checkCamera(first);
                report.putString("export_check", "PASS camera recreate, stale result, grant revoked");
                finish(Activity.RESULT_OK, report);
                return;
            }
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
                stage = "only the designated transfer name and type reach the picker";
                submit("another.gst", "fixture", "application/octet-stream");
                expect("failed");
                submit("grinsight-profile.gst", "fixture", "text/plain");
                expect("failed");
                submit("grinsight-profile.gst", "short", "application/octet-stream");
                expect("failed");
                int beforeTransfer = restored.request;
                submit("grinsight-profile.gst", new String(new char[79]), "application/octet-stream");
                waitFor(() -> restored.request != beforeTransfer);
                int transfer = restored.request;
                runOnMainSync(() -> restored.onActivityResult(transfer, Activity.RESULT_CANCELED, null));
                expect("cancelled");
                stage = "a sealed file is saved and chosen again";
                String sealed = "GrinSight-Move-1\1\2" + new String(new char[40]) + "\1\0\0\0" + "0123456789abcdefg";
                restored.hold = false;
                restored.document = null;
                submit("grinsight-profile.gst", sealed, "application/octet-stream");
                waitFor(() -> clickSave(automation.getRootInActiveWindow(), restored.picker));
                expect("saved");
                Uri moved = restored.document.getData();
                try {
                    restored.hold = true;
                    require(pickTransfer(restored, "gst-abcdefABCD01", moved).equals("selected"));
                    require(read("gst-abcdefABCD01/grinsight-profile.gst").equals(sealed));
                    require(pickTransfer(restored, "gst-abcdefABCD02", target).equals("failed"));
                    require(pickTransfer(restored, "gst-abcdefABCD03", null).equals("cancelled"));
                } finally {
                    require(DocumentsContract.deleteDocument(resolver, moved));
                }
                submit("gst-short", "pick", "application/x-grinsight-transfer");
                expect("failed");
                stage = "repeat log exports";
                for (int i = 0; i < 2; i++) log("diagnostic-" + i);
                checkPair(restored);
                runOnMainSync(restored::finish);
            } finally {
                require(DocumentsContract.deleteDocument(resolver, target));
            }
            report.putString("export_check", "PASS saved recreate stale cancel logs=2 M51 two_saves second_cancel pick_pair duplicate wrong_count cancel GS046 four_grants");
            finish(Activity.RESULT_OK, report);
        } catch (Throwable failure) {
            StringBuilder trace = new StringBuilder();
            for (StackTraceElement frame : failure.getStackTrace()) {
                if (ExportCheck.class.getName().equals(frame.getClassName())) {
                    trace.append(" ").append(frame.getMethodName()).append("@").append(frame.getLineNumber());
                }
            }
            report.putString("export_check", "FAIL " + stage + " " + failure.getClass().getSimpleName() + trace);
            finish(Activity.RESULT_CANCELED, report);
        }
    }

    /** The system's own window of folders, its grant kept, and copies carried by the service's half. */
    private void checkCopies(ExportActivity activity) throws Exception {
        String name = "GrinSight-copy-0a1b2c3d.gst";
        Path folder = Files.createDirectories(files.resolve(CopyFolder.PRIVATE));
        stage = "the wallet's half";
        shell("mkdir -p /sdcard/Documents/GrinSightQA");
        activity.begin = DocumentsContract.buildDocumentUri("com.android.externalstorage.documents", "primary:Documents/GrinSightQA");
        CopyTree tree = new CopyTree(getTargetContext());
        tree.start();
        place(folder, name, "first");
        stage = "the window of folders";
        Files.write(files.resolve(CopyTree.ASK), name.getBytes(StandardCharsets.US_ASCII));
        runOnMainSync(() -> activity.copies.ask());
        long end = SystemClock.elapsedRealtime() + 45000;
        while (CopyFolder.Note.read(folder, name) == null) {
            require(SystemClock.elapsedRealtime() < end);
            clickFolder(automation.getRootInActiveWindow());
            SystemClock.sleep(500);
        }
        require(CopyFolder.Note.read(folder, name).label.equals("Documents/GrinSightQA"));
        stage = "the first copy";
        said(folder, name, "ok ");
        require(shell("cat /sdcard/Documents/GrinSightQA/" + name).endsWith("first"));
        stage = "the next copy";
        place(folder, name, "second");
        waitFor(() -> shellQuietly("cat /sdcard/Documents/GrinSightQA/" + name).endsWith("second"));
        said(folder, name, "ok ");
        require(shell("ls /sdcard/Documents/GrinSightQA").trim().equals(name));
        stage = "a file of the owner in its place";
        shell("rm /sdcard/Documents/GrinSightQA/" + name);
        shell("cp /system/etc/hosts /sdcard/Documents/GrinSightQA/" + name);
        place(folder, name, "third");
        said(folder, name, "foreign");
        require(shell("cat /sdcard/Documents/GrinSightQA/" + name).contains("localhost"));
        stage = "the folder is gone";
        shell("rm -r /sdcard/Documents/GrinSightQA");
        place(folder, name, "fourth");
        waitFor(() -> { String word = state(folder, name); return word.startsWith("gone ") || word.startsWith("failed "); });
        stage = "stopped";
        require(!resolver.getPersistedUriPermissions().isEmpty());
        Files.delete(CopyFolder.Note.path(folder, name));
        waitFor(() -> resolver.getPersistedUriPermissions().isEmpty());
        tree.stop();
        runOnMainSync(activity::finish);
    }

    private static void place(Path folder, String name, String inside) throws Exception {
        String copy = "GrinSight-Move-1\2" + new String(new char[90]).replace('\0', '-') + inside;
        Path next = Files.write(folder.resolve("next.part"), copy.getBytes(StandardCharsets.US_ASCII));
        Files.move(next, folder.resolve(name), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
    }

    private static String state(Path folder, String name) {
        try { return new String(Files.readAllBytes(folder.resolve(name + ".state")), StandardCharsets.US_ASCII); }
        catch (java.io.IOException none) { return ""; }
    }

    private static void said(Path folder, String name, String word) { waitFor(() -> state(folder, name).startsWith(word)); }

    private String shell(String command) throws Exception {
        try (InputStream out = new android.os.ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(command))) {
            java.io.ByteArrayOutputStream all = new java.io.ByteArrayOutputStream();
            byte[] block = new byte[4096];
            for (int n; (n = out.read(block)) > 0; ) all.write(block, 0, n);
            return new String(all.toByteArray(), StandardCharsets.US_ASCII);
        }
    }

    private String shellQuietly(String command) {
        try { return shell(command); } catch (Exception failed) { return ""; }
    }

    /** "Use this folder", then "Allow" of the question after it. */
    private static boolean clickFolder(AccessibilityNodeInfo node) {
        if (node == null) return false;
        String label = String.valueOf(node.getText()).trim();
        if (node.isClickable() && node.isEnabled() && ("android:id/button1".equals(node.getViewIdResourceName())
                || "Use this folder".equalsIgnoreCase(label) || "Allow".equalsIgnoreCase(label))) {
            return node.performAction(AccessibilityNodeInfo.ACTION_CLICK);
        }
        for (int i = 0; i < node.getChildCount(); i++) if (clickFolder(node.getChild(i))) return true;
        return false;
    }

    private void checkCamera(ExportActivity first) throws Exception {
        stage = "camera picker";
        String name = "adimg-" + UUID.randomUUID().toString().replace("-", "").substring(0, 16);
        Path folder = Files.createDirectory(files.resolve(name));
        first.hold = true;
        submit(name, "", "application/x-grinsight-camera");
        waitFor(() -> first.request != 0);
        int id = first.request;
        Uri uri = first.document.getClipData().getItemAt(0).getUri();
        require("image/jpeg".equals(resolver.getType(uri)));
        stage = "recreate while awaiting camera";
        runOnMainSync(first::recreate);
        waitFor(() -> ExportActivity.front != null && ExportActivity.front != first);
        ExportActivity second = ExportActivity.front;
        require(!Files.exists(files.resolve("export-result")));
        runOnMainSync(() -> first.onActivityResult(id, Activity.RESULT_CANCELED, null));
        stage = "camera writes after recreation";
        byte[] image = {(byte) 255, (byte) 216, (byte) 255, (byte) 217};
        try (java.io.OutputStream stream = resolver.openOutputStream(uri)) {
            stream.write(image);
        }
        runOnMainSync(() -> second.onActivityResult(id, Activity.RESULT_OK, null));
        expect("photo");
        require(java.util.Arrays.equals(image, Files.readAllBytes(folder.resolve("image"))));
        require(resolver.getType(uri) == null);
        runOnMainSync(second::finish);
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
        submit(name, text, "text/plain");
    }

    private void submit(String name, String text, String mime) throws Exception {
        for (String slot : new String[]{"export-content", "export-request", "export-result"}) {
            require(!Files.exists(files.resolve(slot)));
        }
        Files.write(files.resolve("export-content"), text.getBytes(StandardCharsets.US_ASCII));
        Path request = Files.write(files.resolve("request.tmp"), (name + "\n" + mime + "\n").getBytes(StandardCharsets.US_ASCII));
        Files.move(request, files.resolve("export-request"), StandardCopyOption.ATOMIC_MOVE);
    }

    private String pickTransfer(ExportActivity activity, String folder, Uri chosen) throws Exception {
        Files.createDirectory(files.resolve(folder));
        int before = activity.request;
        submit(folder, "pick", "application/x-grinsight-transfer");
        waitFor(() -> activity.request != before);
        int id = activity.request;
        Intent answer = chosen == null ? null : new Intent().setData(chosen).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        runOnMainSync(() -> activity.onActivityResult(id, chosen == null ? Activity.RESULT_CANCELED : Activity.RESULT_OK, answer));
        waitFor(() -> Files.exists(files.resolve("export-result")));
        String word = read("export-result");
        Files.delete(files.resolve("export-result"));
        return word;
    }

    private Uri saveReceipt(ExportActivity activity, String name, String contents, boolean cancel) throws Exception {
        activity.hold = false;
        activity.document = null;
        int previous = activity.request;
        submit(name, contents, "application/octet-stream");
        waitFor(() -> activity.request != previous);
        if (cancel) {
            waitFor(() -> {
                AccessibilityNodeInfo root = automation.getRootInActiveWindow();
                return root != null && activity.picker.contentEquals(String.valueOf(root.getPackageName()));
            });
            require(automation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK));
            expect("cancelled");
            require(activity.document == null);
            return null;
        }
        waitFor(() -> clickSave(automation.getRootInActiveWindow(), activity.picker));
        expect("saved");
        require(activity.document != null && activity.document.getData() != null);
        return activity.document.getData();
    }

    private void select(ExportActivity activity, String expected, Uri document) throws Exception {
        // Reuse the actual grant from DocumentsUI. Intercept only the choice
        // so that a cancellation is deterministic.
        activity.hold = true;
        int previous = activity.request;
        Path folder = Files.createTempDirectory(files, "qa-");
        String request = "gsz-" + UUID.randomUUID().toString().substring(0, 8) + "pick";
        Path staging = Files.move(folder, files.resolve(request));
        try {
            submit(request, "pick", "application/x-grinsight-point");
            waitFor(() -> activity.request != previous);
            require(activity.selectingPair);
            Intent result = new Intent().addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            if (document != null) result.setData(document);
            runOnMainSync(() -> activity.onActivityResult(activity.request,
                    document == null ? Activity.RESULT_CANCELED : Activity.RESULT_OK, result));
            expect(expected);
            if ("selected".equals(expected)) require(read(request + "/point.gszkr").equals("point"));
        } finally {
            Files.deleteIfExists(staging.resolve("point.gszkr"));
            Files.deleteIfExists(staging);
        }
    }

    private void checkPair(ExportActivity activity) throws Exception {
        String name = "GrinSight-Mainnet-4" + System.currentTimeMillis() + ".gszkr";
        stage = "point cancelled save";
        saveReceipt(activity, name, "point", true);
        stage = "point save";
        Uri point = saveReceipt(activity, name, "point", false);
        try {
            verify(point, "point");
            stage = "point cancelled selection";
            select(activity, "cancelled", null);
            stage = "point selection";
            select(activity, "selected", point);
        } finally {
            require(DocumentsContract.deleteDocument(resolver, point));
        }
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
