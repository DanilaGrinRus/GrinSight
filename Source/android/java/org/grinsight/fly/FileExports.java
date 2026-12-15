package org.grinsight.fly;

import android.app.Activity;
import android.content.ComponentName;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.MediaStore;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ProviderInfo;
import android.content.pm.ResolveInfo;
import android.net.Uri;
import android.os.FileObserver;
import android.os.Process;
import android.provider.DocumentsContract;
import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.Arrays;
import java.util.List;

/**
 * 0.5.1: a contact card or a QR picture saved where the owner chooses. The
 * window leaves the bytes and a request (name and type) in the app's private
 * files; the system's window of places is opened only while the activity is in
 * front, and the result is left for the window as one word.
 */
final class FileExports {
    private static final String PICKER = "org.grinsight.fly.export.picker";
    private static final String DOWNLOAD = "org.grinsight.fly.export.download";
    private static final String NEXT = "org.grinsight.fly.export.next";
    private static final String CONTENT = "export-content";
    private static final String ASK = "export-request";
    private static final String RESULT = "export-result";
    private static final long MAX_BYTES = 2L * 1024 * 1024;

    private final Activity activity;
    private final File files;
    private FileObserver observer;
    private byte[] pending;
    private int request;
    // One private slot per app. Only the main looper changes its owner.
    // A Downloads worker survives recreation; a picker's snapshot does not.
    private static int nextRequest = 4711;
    private static int activePicker;
    private static boolean writing;
    private static boolean initialized;

    // The activity can be resumed before its window is on top (e.g. after
    // a permission dialog). Do not launch a picker behind another window.
    void focused() {
        if (observer != null && !writing && pending == null && Files.exists(slot(ASK))) ask(observer);
    }

    FileExports(Activity activity) {
        this.activity = activity;
        files = activity.getFilesDir();
    }

    void save(Bundle state) {
        // Never put the bytes, a URI or the file name in saved instance state.
        state.putInt(NEXT, nextRequest);
        if (pending != null && request == activePicker) state.putInt(PICKER, request);
        if (writing) state.putBoolean(DOWNLOAD, true);
    }

    void start(Bundle state) {
        boolean firstWindow = !initialized;
        initialized = true;
        if (state != null) nextRequest = Math.max(nextRequest, state.getInt(NEXT));
        if (writing) return;
        if (state == null) {
            if (activePicker != 0) return;
            discard(ASK);
            discard(CONTENT);
            discard(RESULT);
            return;
        }
        // In this process destroy() or the worker has already reported a
        // completed operation. An old Bundle must not claim a new payload
        // between Rust writing CONTENT and publishing ASK.
        if (!firstWindow && activePicker == 0) return;
        int lost = state.getInt(PICKER);
        if (activePicker != 0 && activePicker != lost) return;
        if (lost == 0 && !state.getBoolean(DOWNLOAD)) return;
        activePicker = 0;
        // A result already delivered, or a queued request, belongs to the UI.
        if (!Files.exists(slot(ASK)) && !Files.exists(slot(RESULT)) && Files.exists(slot(CONTENT))) {
            finish("failed");
        }
    }

    void destroy() {
        if (pending == null) return;
        Arrays.fill(pending, (byte) 0);
        pending = null;
        if (request == activePicker) {
            activePicker = 0;
            finish("failed");
        }
    }

    void resume() {
        observer = new FileObserver(files.getAbsolutePath(), FileObserver.MOVED_TO) {
            @Override public void onEvent(int event, String path) {
                if (ASK.equals(path)) activity.runOnUiThread(() -> ask(this));
            }
        };
        observer.startWatching();
        // a request left while the activity was away
        focused();
    }

    void pause() {
        if (observer != null) observer.stopWatching();
        observer = null;
    }

    private void ask(FileObserver sender) {
        if (observer != sender || activePicker != 0 || writing || activity.isFinishing()
                || activity.isDestroyed() || !activity.hasWindowFocus()) return;
        List<String> lines;
        try {
            if (Files.size(slot(ASK)) > 512) throw new IOException("oversize request");
            lines = Files.readAllLines(slot(ASK), StandardCharsets.UTF_8);
            Files.delete(slot(ASK));
        } catch (IOException gone) {
            if (Files.exists(slot(ASK))) {
                discard(ASK);
                finish("failed");
            }
            return;
        }
        boolean receipt = lines.size() == 2
                && lines.get(0).matches("GrinSight-(Mainnet|Testnet)-[1-9][0-9]{0,19}\\.(gsz|gskpoint)")
                && lines.get(1).equals("application/octet-stream");
        if (!receipt && (lines.size() != 2 || !lines.get(0).matches("[a-z0-9-]{1,40}\\.(txt|png)")
                || !lines.get(1).matches("text/plain|image/png"))) {
            finish("failed");
            return;
        }
        if ((receipt && Build.VERSION.SDK_INT >= 29)
                || LogDownload.applies(Build.VERSION.SDK_INT, lines.get(0), lines.get(1))) {
            // Only a requested diagnostic or a public receipt goes to Downloads.
            // Cards, books and QR pictures always use the system picker.
            final byte[] payload;
            try { payload = snapshot(); }
            catch (IOException | SecurityException failed) { finish("failed"); return; }
            writeAsync(payload, () -> {
                String name = receipt ? lines.get(0) : "grinsight-network-" + System.currentTimeMillis() + ".txt";
                String folder = Environment.DIRECTORY_DOWNLOADS + (receipt ? "/GrinSight" : "");
                boolean saved = writeDownload(payload, name, lines.get(1), folder);
                return saved ? (receipt ? "downloaded" : name) : "failed";
            });
            return;
        }
        Intent create = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        create.addCategory(Intent.CATEGORY_OPENABLE);
        create.setType(lines.get(1));
        create.putExtra(Intent.EXTRA_TITLE, lines.get(0));
        PackageManager packages = activity.getPackageManager();
        List<ResolveInfo> pickers = packages.queryIntentActivities(
                create, PackageManager.MATCH_DEFAULT_ONLY | PackageManager.MATCH_SYSTEM_ONLY);
        if (pickers.isEmpty() || pickers.get(0).activityInfo == null) { finish("failed"); return; }
        ResolveInfo picker = pickers.get(0);
        create.setComponent(new ComponentName(picker.activityInfo.packageName, picker.activityInfo.name));
        try {
            pending = snapshot();
            request = activePicker = nextRequest++;
            activity.startActivityForResult(create, request);
        } catch (IOException | RuntimeException unavailable) {
            activePicker = 0;
            if (pending != null) Arrays.fill(pending, (byte) 0);
            pending = null;
            finish("failed");
        }
    }

    private byte[] snapshot() throws IOException {
        try (java.io.InputStream source = Files.newInputStream(slot(CONTENT));
             java.io.ByteArrayOutputStream snapshot = new java.io.ByteArrayOutputStream()) {
            byte[] chunk = new byte[8192];
            int count;
            while ((count = source.read(chunk)) != -1) {
                if (snapshot.size() + count > MAX_BYTES) throw new IOException("oversize export");
                snapshot.write(chunk, 0, count);
            }
            if (snapshot.size() == 0) throw new IOException("empty export");
            return snapshot.toByteArray();
        }
    }

    @android.annotation.TargetApi(29)
    private boolean writeDownload(byte[] bytes, String name, String type, String folder) {
        ContentResolver resolver = activity.getContentResolver();
        return LogDownload.save(new LogDownload.Store<Uri>() {
            public Uri create() {
                ContentValues row = new ContentValues();
                row.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
                row.put(MediaStore.MediaColumns.MIME_TYPE, type);
                row.put(MediaStore.MediaColumns.RELATIVE_PATH, folder);
                row.put(MediaStore.MediaColumns.IS_PENDING, 1);
                return resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, row);
            }
            public OutputStream open(Uri target) throws IOException {
                return resolver.openOutputStream(target, "w");
            }
            public boolean publish(Uri target) {
                ContentValues row = new ContentValues();
                row.put(MediaStore.MediaColumns.IS_PENDING, 0);
                return resolver.update(target, row, null, null) == 1;
            }
            public void discard(Uri target) { resolver.delete(target, null, null); }
        }, bytes);
    }

    void result(int id, int code, Intent data) {
        if (id != request || id != activePicker || pending == null) return;
        activePicker = 0;
        byte[] bytes = pending;
        pending = null;
        Uri place = code == Activity.RESULT_OK && data != null ? data.getData() : null;
        if (place == null) {
            Arrays.fill(bytes, (byte) 0);
            finish("cancelled");
            return;
        }
        writeAsync(bytes, () -> {
            if (!mayWrite(data, place)) return "failed";
            try (OutputStream out = activity.getContentResolver().openOutputStream(place, "wt")) {
                if (out == null) return "failed";
                out.write(bytes);
            }
            return "saved";
        });
    }

    // A document provider can wait for a remote disk even on close. Keep the
    // private slot owned until the write and close have both completed.
    private void writeAsync(byte[] bytes, ExportWriter.Operation operation) {
        writing = true;
        try {
            new Thread(() -> {
                String result = ExportWriter.complete(bytes, operation);
                activity.runOnUiThread(() -> {
                    writing = false;
                    finish(result);
                    focused();
                });
            }, "grinsight-file-export").start();
        } catch (RuntimeException unavailable) {
            Arrays.fill(bytes, (byte) 0);
            writing = false;
            finish("failed");
        }
    }

    private boolean mayWrite(Intent data, Uri place) {
        int grant = Intent.FLAG_GRANT_WRITE_URI_PERMISSION;
        if (!ContentResolver.SCHEME_CONTENT.equals(place.getScheme()) || place.getAuthority() == null
                || (data.getFlags() & grant) == 0
                || activity.checkUriPermission(place, Process.myPid(), Process.myUid(), grant)
                        != PackageManager.PERMISSION_GRANTED) return false;
        ProviderInfo provider = activity.getPackageManager().resolveContentProvider(place.getAuthority(), 0);
        return provider != null && !activity.getPackageName().equals(provider.packageName)
                && DocumentsContract.isDocumentUri(activity, place);
    }

    private void finish(String word) {
        // Keep the slot occupied until the result is visible. Rust tests
        // CONTENT before RESULT, in the same order as this atomic handoff.
        try {
            Files.write(slot(CONTENT), word.getBytes(StandardCharsets.US_ASCII));
            Files.move(slot(CONTENT), slot(RESULT), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException ignored) {
            discard(CONTENT);
        }
    }

    private Path slot(String name) { return new File(files, name).toPath(); }

    private void discard(String name) {
        try { Files.deleteIfExists(slot(name)); } catch (IOException ignored) {}
    }
}
