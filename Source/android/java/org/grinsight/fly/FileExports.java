package org.grinsight.fly;

import android.app.Activity;
import android.content.ClipData;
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
import android.database.Cursor;
import android.net.Uri;
import android.os.FileObserver;
import android.os.Process;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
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
    // Match the verifier's public container sizes. Do not raise the cap for
    // cards, QR images, logs, or an unrecognised extension.
    private static final long MAX_GSZ = 2_163_106L;
    private static final long MAX_GSKPOINT = 2_099_471L;
    private static final long MAX_GSRPOINT = 16L + 8 + 328 + (2 << 20) + 160 + 3 * 64 * 32 + (16 << 20);
    private static final long MAX_GSK51 = 4_194_812L;

    private final Activity activity;
    private final File files;
    private final boolean useReceiptDownloads;
    private FileObserver observer;
    private boolean ownsObserver;
    private byte[] pending;
    private long transferSize;
    private Path importFolder;
    private Path photoFolder;
    private Uri captureUri;
    private int request;
    // One private slot per app. Only the main looper changes its owner.
    // Documents are cancelled on recreation. Only an active camera gets
    // handed to the new activity, without retaining an activity or bytes.
    private static final class Camera {
        final int request;
        final Path folder;
        final Uri uri;

        Camera(int request, Path folder, Uri uri) {
            this.request = request;
            this.folder = folder;
            this.uri = uri;
        }
    }
    private static Camera detachedCamera;
    private boolean savedCamera;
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
        this(activity, true);
    }

    // The older document-picker path can also run on newer Android releases.
    FileExports(Activity activity, boolean preferDownloads) {
        this.activity = activity;
        files = activity.getFilesDir();
        useReceiptDownloads = preferDownloads && Build.VERSION.SDK_INT >= 29;
    }

    void save(Bundle state) {
        // Never put the bytes, a URI or the file name in saved instance state.
        state.putInt(NEXT, nextRequest);
        if (pending != null && request == activePicker) {
            state.putInt(PICKER, request);
            savedCamera = captureUri != null;
        }
        if (writing) state.putBoolean(DOWNLOAD, true);
    }

    void start(Bundle state) {
        boolean firstWindow = !initialized;
        initialized = true;
        if (firstWindow) PhotoSource.discardInterrupted(files.toPath());
        if (state != null) nextRequest = Math.max(nextRequest, state.getInt(NEXT));
        if (writing) return;
        Camera camera = detachedCamera;
        if (camera != null && activePicker == camera.request) {
            detachedCamera = null;
            if (state != null && state.getInt(PICKER) == camera.request
                    && Files.exists(slot(CONTENT)) && !Files.exists(slot(RESULT))
                    && Files.isDirectory(camera.folder, java.nio.file.LinkOption.NOFOLLOW_LINKS)) {
                request = camera.request;
                photoFolder = camera.folder;
                captureUri = camera.uri;
                pending = new byte[0];
                return;
            }
            BoardPhotoCapture.end(activity, camera.uri);
            activePicker = 0;
            if (Files.exists(slot(CONTENT)) && !Files.exists(slot(RESULT))) finish("failed");
            return;
        }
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
        if (savedCamera && captureUri != null && request == activePicker && !activity.isFinishing()) {
            detachedCamera = new Camera(request, photoFolder, captureUri);
            pending = null;
            captureUri = null;
            photoFolder = null;
            return;
        }
        clearPhoto();
        Arrays.fill(pending, (byte) 0);
        pending = null;
        transferSize = 0;
        importFolder = null;
        if (request == activePicker) {
            activePicker = 0;
            finish("failed");
        }
    }

    void moved(String path) {
        if (ASK.equals(path)) focused();
    }

    void resume(FileObserver shared) {
        ownsObserver = false;
        observer = shared;
        focused();
    }

    // The standalone export test activity has no other directory consumers.
    void resume() {
        ownsObserver = true;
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
        if (ownsObserver && observer != null) observer.stopWatching();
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
        boolean importing = lines.size() == 2
                && lines.get(0).matches("(m51|gs46)-[A-Za-z0-9]{12}")
                && lines.get(1).equals("application/x-grinsight-m51");
        if (lines.size() == 2 && PhotoSource.validDirectory(lines.get(0))
                && (lines.get(1).equals("application/x-grinsight-image")
                || lines.get(1).equals("application/x-grinsight-camera"))) {
            choosePhoto(slot(lines.get(0)), lines.get(1).equals("application/x-grinsight-camera"));
            return;
        }
        boolean receipt = lines.size() == 2
                && lines.get(0).matches("GrinSight-(Mainnet|Testnet)-[1-9][0-9]{0,19}\\.(gsz|gskpoint|gsk51|gsrpoint)")
                && lines.get(1).equals("application/octet-stream");
        // An encrypted profile always goes to the user's document picker.
        boolean transfer = lines.size() == 2 && lines.get(0).equals("grinsight-profile.gst")
                && lines.get(1).equals("application/octet-stream");
        if (!receipt && !importing && !transfer && (lines.size() != 2 || !lines.get(0).matches("[a-z0-9-]{1,40}\\.(txt|png)")
                || !lines.get(1).matches("text/plain|image/png"))) {
            finish("failed");
            return;
        }
        long limit = transfer ? (64L << 20) + 78 : receipt ? receiptLimit(lines.get(0)) : MAX_BYTES;
        if ((receipt && useReceiptDownloads)
                || LogDownload.applies(Build.VERSION.SDK_INT, lines.get(0), lines.get(1))) {
            // Only a requested diagnostic or a public receipt goes to Downloads.
            // Cards, books and QR pictures always use the system picker.
            final byte[] payload;
            try { payload = snapshot(limit); }
            catch (IOException | SecurityException failed) { finish("failed"); return; }
            writeAsync(payload, () -> {
                String name = receipt ? lines.get(0) : "grinsight-network-" + System.currentTimeMillis() + ".txt";
                String folder = Environment.DIRECTORY_DOWNLOADS + (receipt ? "/GrinSight" : "");
                boolean saved = writeDownload(payload, name, lines.get(1), folder);
                return saved ? (receipt ? "downloaded" : name) : "failed";
            });
            return;
        }
        Intent create = new Intent(importing ? Intent.ACTION_OPEN_DOCUMENT : Intent.ACTION_CREATE_DOCUMENT);
        create.addCategory(Intent.CATEGORY_OPENABLE);
        if (importing) {
            // Newly exported receipts usually do not appear under Recents.
            // This is a starting location only. DocumentsUI grants access
            // exclusively to files selected by the user.
            if (useReceiptDownloads) {
                create.putExtra(DocumentsContract.EXTRA_INITIAL_URI, DocumentsContract.buildDocumentUri(
                        "com.android.externalstorage.documents",
                        "primary:" + Environment.DIRECTORY_DOWNLOADS + "/GrinSight"));
            }
            create.setType("*/*");
            create.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            create.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        } else {
            create.setType(lines.get(1));
            create.putExtra(Intent.EXTRA_TITLE, lines.get(0));
            if (transfer) create.putExtra(Intent.EXTRA_LOCAL_ONLY, true);
        }
        PackageManager packages = activity.getPackageManager();
        List<ResolveInfo> pickers = packages.queryIntentActivities(
                create, PackageManager.MATCH_DEFAULT_ONLY | PackageManager.MATCH_SYSTEM_ONLY);
        if (pickers.isEmpty() || pickers.get(0).activityInfo == null) { finish("failed"); return; }
        ResolveInfo picker = pickers.get(0);
        create.setComponent(new ComponentName(picker.activityInfo.packageName, picker.activityInfo.name));
        try {
            importFolder = importing ? slot(lines.get(0)) : null;
            transferSize = transfer ? Files.size(slot(CONTENT)) : 0;
            if (transfer && (transferSize <= 78 || transferSize > limit
                    || !Files.isRegularFile(slot(CONTENT), java.nio.file.LinkOption.NOFOLLOW_LINKS))) {
                throw new IOException("invalid transfer file");
            }
            pending = importing || transfer ? new byte[0] : snapshot(limit);
            request = activePicker = nextRequest++;
            activity.startActivityForResult(create, request);
        } catch (IOException | RuntimeException unavailable) {
            activePicker = 0;
            if (pending != null) Arrays.fill(pending, (byte) 0);
            pending = null;
            transferSize = 0;
            importFolder = null;
            finish("failed");
        }
    }

    private void choosePhoto(Path folder, boolean camera) {
        savedCamera = false;
        if (!Files.isDirectory(folder, java.nio.file.LinkOption.NOFOLLOW_LINKS)) {
            finish("failed");
            return;
        }
        try {
            Intent intent = new Intent(camera ? MediaStore.ACTION_IMAGE_CAPTURE : Intent.ACTION_OPEN_DOCUMENT);
            if (camera) {
                captureUri = BoardPhotoCapture.begin(activity, folder);
                intent.putExtra(MediaStore.EXTRA_OUTPUT, captureUri);
                intent.setClipData(ClipData.newRawUri("GrinSight", captureUri));
                intent.addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION | Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } else {
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("image/*");
                intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{"image/jpeg", "image/png", "image/webp"});
                intent.putExtra(Intent.EXTRA_LOCAL_ONLY, true);
                intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            }
            List<ResolveInfo> pickers = activity.getPackageManager().queryIntentActivities(
                    intent, PackageManager.MATCH_DEFAULT_ONLY | PackageManager.MATCH_SYSTEM_ONLY);
            if (pickers.isEmpty() || pickers.get(0).activityInfo == null) {
                clearPhoto();
                finish("failed");
                return;
            }
            ResolveInfo picker = pickers.get(0);
            intent.setComponent(new ComponentName(picker.activityInfo.packageName, picker.activityInfo.name));
            photoFolder = folder;
            pending = new byte[0];
            request = activePicker = nextRequest++;
            activity.startActivityForResult(intent, request);
        } catch (RuntimeException unavailable) {
            activePicker = 0;
            pending = null;
            clearPhoto();
            finish("failed");
        }
    }

    private void clearPhoto() {
        BoardPhotoCapture.end(activity, captureUri);
        captureUri = null;
        photoFolder = null;
    }

    private String readPhoto(Path folder, boolean camera, Intent data) throws IOException {
        if (camera) {
            Path file = folder.resolve("capture.jpg");
            if (!Files.isRegularFile(file, java.nio.file.LinkOption.NOFOLLOW_LINKS)) return "failed";
            if (Files.size(file) > PhotoSource.MAX) return "too-large";
            try (InputStream source = Files.newInputStream(file)) {
                return PhotoSource.copy(source, folder);
            }
        }
        int read = Intent.FLAG_GRANT_READ_URI_PERMISSION;
        if (data == null || (data.getFlags() & read) == 0 || !mayAccess(data.getData(), read)) return "failed";
        try (InputStream source = activity.getContentResolver().openInputStream(data.getData())) {
            return PhotoSource.copy(source, folder);
        }
    }

    private static long receiptLimit(String name) {
        if (name.endsWith(".gsz")) return MAX_GSZ;
        if (name.endsWith(".gskpoint")) return MAX_GSKPOINT;
        if (name.endsWith(".gsk51")) return MAX_GSK51;
        if (name.endsWith(".gsrpoint")) return MAX_GSRPOINT;
        return 0;
    }

    private byte[] snapshot(long limit) throws IOException {
        long size = Files.size(slot(CONTENT));
        if (size <= 0 || size > limit) throw new IOException("invalid export size");
        try (java.io.DataInputStream source = new java.io.DataInputStream(Files.newInputStream(slot(CONTENT)))) {
            byte[] snapshot = new byte[(int) size];
            source.readFully(snapshot);
            if (source.read() != -1) throw new IOException("changed export size");
            return snapshot;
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
        long size = transferSize;
        transferSize = 0;
        if (photoFolder != null) {
            Path folder = photoFolder;
            boolean camera = captureUri != null;
            clearPhoto();
            if (code != Activity.RESULT_OK) {
                finish("cancelled");
            } else {
                writeAsync(bytes, () -> readPhoto(folder, camera, data));
            }
            return;
        }
        if (importFolder != null) {
            Path folder = importFolder;
            importFolder = null;
            if (code != Activity.RESULT_OK || data == null) {
                finish("cancelled");
            } else {
                writeAsync(bytes, () -> readCheckpoint(folder, data));
            }
            return;
        }
        Uri place = code == Activity.RESULT_OK && data != null ? data.getData() : null;
        if (place == null) {
            Arrays.fill(bytes, (byte) 0);
            finish("cancelled");
            return;
        }
        writeAsync(bytes, () -> {
            if (!mayWrite(data, place)) return "failed";
            if (size != 0) {
                // CONTENT stays reserved until finish() reports the result.
                // Only ACTION_CREATE_DOCUMENT returns a new transfer destination.
                ContentResolver resolver = activity.getContentResolver();
                try (InputStream input = Files.newInputStream(slot(CONTENT), java.nio.file.LinkOption.NOFOLLOW_LINKS);
                     OutputStream out = resolver.openOutputStream(place, "wt")) {
                    if (out == null) throw new IOException("no stream");
                    ExportWriter.copyTransfer(input, out, size);
                } catch (IOException | RuntimeException failure) {
                    try { DocumentsContract.deleteDocument(resolver, place); }
                    catch (IOException | RuntimeException ignored) { /* Provider may refuse cleanup. */ }
                    return "failed";
                }
                return "saved";
            }
            try (OutputStream out = activity.getContentResolver().openOutputStream(place, "wt")) {
                if (out == null) return "failed";
                out.write(bytes);
            }
            return "saved";
        });
    }

    // Only public documents explicitly selected by the user. Neither
    // provider paths nor display names become destinations. The Rust owner
    // drops the whole fresh directory on failure, cancellation or completion.
    private String readCheckpoint(Path folder, Intent data) throws IOException {
        // The Rust picker creates a fresh folder for the selected operation.
        // Never search a provider for siblings or accept a partial selection.
        boolean bundle = folder.getFileName().toString().startsWith("gs46-");
        ClipData clip = data.getClipData();
        if (clip == null || clip.getItemCount() != (bundle ? 4 : 2)
                || !Files.isDirectory(folder, java.nio.file.LinkOption.NOFOLLOW_LINKS)
                || (data.getFlags() & Intent.FLAG_GRANT_READ_URI_PERMISSION) == 0) return "failed";
        int kinds = 0;
        String stem = null;
        ContentResolver resolver = activity.getContentResolver();
        for (int i = 0; i < clip.getItemCount(); i++) {
            Uri uri = clip.getItemAt(i).getUri();
            if (!mayAccess(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)) return "failed";
            String extension;
            try (Cursor cursor = resolver.query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
                if (cursor == null || !cursor.moveToFirst()) return "failed";
                String name = cursor.getString(cursor.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME));
                if (name == null || name.length() > 512) return "failed";
                int dot = name.lastIndexOf('.');
                if (dot <= 0) return "failed";
                if (bundle) {
                    String base = name.substring(0, dot);
                    if (stem != null && !stem.equals(base)) return "failed";
                    stem = base;
                }
                extension = name.substring(dot).toLowerCase(java.util.Locale.ROOT);
            }
            int kind;
            if (extension.equals(".gsz")) kind = 1;
            else if (extension.equals(".gsk51")) kind = 2;
            else if (bundle && extension.equals(".gskpoint")) kind = 4;
            else if (bundle && extension.equals(".gsrpoint")) kind = 8;
            else return "failed";
            if ((kinds & kind) != 0) return "failed";
            kinds |= kind;
            long remaining = receiptLimit(extension);
            try (InputStream source = resolver.openInputStream(uri);
                 OutputStream target = Files.newOutputStream(folder.resolve("point" + extension),
                         StandardOpenOption.WRITE, StandardOpenOption.CREATE_NEW)) {
                if (source == null) return "failed";
                byte[] chunk = new byte[8192];
                int count;
                while ((count = source.read(chunk)) != -1) {
                    if (count <= 0 || count > remaining) return "failed";
                    target.write(chunk, 0, count);
                    remaining -= count;
                }
                if (remaining == receiptLimit(extension)) return "failed";
            }
        }
        return kinds == (bundle ? 15 : 3) ? "selected" : "failed";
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
        return (data.getFlags() & grant) != 0 && mayAccess(place, grant);
    }

    private boolean mayAccess(Uri place, int grant) {
        if (place == null || !ContentResolver.SCHEME_CONTENT.equals(place.getScheme()) || place.getAuthority() == null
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
