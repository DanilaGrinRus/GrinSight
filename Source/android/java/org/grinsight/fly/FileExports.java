package org.grinsight.fly;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.ContentResolver;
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
import java.util.List;

/**
 * 0.5.1: a contact card or a QR picture saved where the owner chooses. The
 * window leaves the bytes and a request (name and type) in the app's private
 * files; the system's window of places is opened only while the activity is in
 * front, and the result is left for the window as one word.
 */
final class FileExports {
    static final int REQUEST = 4711;
    private static final String CONTENT = "export-content";
    private static final String ASK = "export-request";
    private static final String RESULT = "export-result";
    private static final long MAX_BYTES = 2L * 1024 * 1024;

    private final Activity activity;
    private final File files;
    private FileObserver observer;
    private byte[] pending;

    FileExports(Activity activity) {
        this.activity = activity;
        files = activity.getFilesDir();
    }

    void start() {
        discard(ASK);
        discard(CONTENT);
        discard(RESULT);
    }

    void resume() {
        observer = new FileObserver(files.getAbsolutePath(), FileObserver.MOVED_TO) {
            @Override public void onEvent(int event, String path) {
                if (ASK.equals(path)) activity.runOnUiThread(() -> ask(this));
            }
        };
        observer.startWatching();
        // a request left while the activity was away
        if (Files.exists(slot(ASK)) && pending == null) ask(observer);
    }

    void pause() {
        if (observer != null) observer.stopWatching();
        observer = null;
    }

    private void ask(FileObserver sender) {
        if (observer != sender || pending != null || activity.isFinishing() || activity.isDestroyed()) return;
        List<String> lines;
        try {
            if (Files.size(slot(ASK)) > 512) { finish("failed"); return; }
            lines = Files.readAllLines(slot(ASK), StandardCharsets.UTF_8);
        } catch (IOException gone) {
            return;
        } finally {
            discard(ASK);
        }
        if (lines.size() != 2 || !lines.get(0).matches("[a-z0-9-]{1,40}\\.(txt|png)")
                || !lines.get(1).matches("text/plain|image/png")) {
            finish("failed");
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
            try (java.io.InputStream source = Files.newInputStream(slot(CONTENT));
                 java.io.ByteArrayOutputStream snapshot = new java.io.ByteArrayOutputStream()) {
                byte[] chunk = new byte[8192];
                int count;
                while ((count = source.read(chunk)) != -1) {
                    if (snapshot.size() + count > MAX_BYTES) { finish("failed"); return; }
                    snapshot.write(chunk, 0, count);
                }
                pending = snapshot.toByteArray();
            }
            activity.startActivityForResult(create, REQUEST);
        } catch (ActivityNotFoundException | SecurityException | IOException unavailable) {
            pending = null;
            finish("failed");
        }
    }

    void result(int code, Intent data) {
        byte[] bytes = pending;
        pending = null;
        if (bytes == null) return;
        Uri place = code == Activity.RESULT_OK && data != null ? data.getData() : null;
        if (place == null) { finish("cancelled"); return; }
        try {
            if (!mayWrite(data, place)) { finish("failed"); return; }
            try (OutputStream out = activity.getContentResolver().openOutputStream(place, "wt")) {
                if (out == null) { finish("failed"); return; }
                out.write(bytes);
            }
            finish("saved");
        } catch (IOException | SecurityException | IllegalArgumentException failed) {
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
        discard(CONTENT);
        Path staged = null;
        try {
            staged = Files.createTempFile(files.toPath(), "export-", ".tmp");
            Files.write(staged, word.getBytes(StandardCharsets.US_ASCII));
            Files.move(staged, slot(RESULT), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException ignored) {
            // the window then says nothing; the file was not written either way
        } finally {
            if (staged != null) {
                try { Files.deleteIfExists(staged); } catch (IOException ignored) {}
            }
        }
    }

    private Path slot(String name) { return new File(files, name).toPath(); }

    private void discard(String name) {
        try { Files.deleteIfExists(slot(name)); } catch (IOException ignored) {}
    }
}
