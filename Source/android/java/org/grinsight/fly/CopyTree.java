package org.grinsight.fly;

import android.annotation.TargetApi;
import android.app.Activity;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.UriPermission;
import android.database.Cursor;
import android.net.Uri;
import android.os.FileObserver;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

/**
 * The Android side of {@link CopyFolder}. The window asks for a folder once
 * ({@link Picker}); the service carries every new copy there, also while the
 * window is closed.
 */
final class CopyTree {
    /** The window leaves the name of its copy here; the activity opens the system's window. */
    static final String ASK = "copy-folder-request";
    private static final int REQUEST = 4611;
    private static final int GRANT = Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;

    private final Context context;
    private final Path folder;
    private static final long ROUND = 15;
    private final ScheduledExecutorService work = Executors.newSingleThreadScheduledExecutor(task -> {
        Thread thread = new Thread(task, "copy-folder");
        thread.setDaemon(true);
        return thread;
    });
    private FileObserver observer;

    CopyTree(Context context) {
        this.context = context;
        folder = new File(context.getFilesDir(), CopyFolder.PRIVATE).toPath();
    }

    /** In the service. What was left undone when it ended is done first. */
    void start() {
        try {
            Files.createDirectories(folder);
        } catch (IOException unavailable) {
            return;
        }
        observer = new FileObserver(folder.toString(), FileObserver.MOVED_TO | FileObserver.DELETE) {
            @Override public void onEvent(int event, String path) {
                if (path == null) return;
                String name = path.endsWith(".tree") ? path.substring(0, path.length() - 5) : path;
                if (!name.matches(CopyFolder.NAME)) return;
                if ((event & FileObserver.DELETE) != 0) later(CopyTree.this::release);
                else later(() -> carry(name));
            }
        };
        observer.startWatching();
        later(() -> {
            release();
            String[] names = folder.toFile().list();
            for (String name : names == null ? new String[0] : names) if (name.matches(CopyFolder.NAME)) carry(name);
        });
        // what did not get there is tried again, also when nothing new is written
        try {
            work.scheduleWithFixedDelay(() -> {
                try { again(System.currentTimeMillis()); } catch (RuntimeException ignored) { /* the next round */ }
            }, ROUND, ROUND, TimeUnit.MINUTES);
        } catch (RejectedExecutionException ended) {
            // the service is going away
        }
    }

    private void again(long now) {
        String[] names = folder.toFile().list();
        for (String name : names == null ? new String[0] : names) {
            if (name.matches(CopyFolder.NAME) && CopyFolder.due(folder, name, now)) carry(name);
        }
    }

    void stop() {
        if (observer != null) observer.stopWatching();
        work.shutdownNow();
    }

    private void later(Runnable task) {
        try {
            work.execute(() -> {
                try { task.run(); } catch (RuntimeException ignored) { /* the next copy tries again */ }
            });
        } catch (RejectedExecutionException ended) {
            // the service is going away; the next start looks at every copy
        }
    }

    void carry(String name) {
        CopyFolder.Note note = CopyFolder.Note.read(folder, name);
        if (note == null || !Files.exists(folder.resolve(name))) return;
        Uri tree = Uri.parse(note.tree);
        String word = granted(tree) ? CopyFolder.put(folder, name, new Tree(context.getContentResolver(), tree)) : "gone";
        // the owner may have stopped it meanwhile, or chosen another folder: that one has its own turn
        CopyFolder.Note now = CopyFolder.Note.read(folder, name);
        if (now != null && now.tree.equals(note.tree)) CopyFolder.say(folder, name, word, System.currentTimeMillis());
    }

    private boolean granted(Uri tree) {
        for (UriPermission held : context.getContentResolver().getPersistedUriPermissions()) {
            if (held.getUri().equals(tree) && held.isReadPermission() && held.isWritePermission()) return true;
        }
        return false;
    }

    /** Give back the folders no copy goes to any more. */
    private void release() {
        Set<String> used = new HashSet<>();
        String[] names = folder.toFile().list();
        for (String name : names == null ? new String[0] : names) {
            if (!name.endsWith(".tree")) continue;
            CopyFolder.Note note = CopyFolder.Note.read(folder, name.substring(0, name.length() - 5));
            // one that cannot be read says nothing: nothing is given back
            if (note == null) return;
            used.add(note.tree);
        }
        ContentResolver resolver = context.getContentResolver();
        for (UriPermission held : resolver.getPersistedUriPermissions()) {
            if (!used.contains(held.getUri().toString())) resolver.releasePersistableUriPermission(held.getUri(), GRANT);
        }
    }

    /** In the activity: the system's window of folders. */
    static final class Picker {
        private final Activity activity;
        private final Path folder;
        private String name;

        Picker(Activity activity, String waiting) {
            this.activity = activity;
            folder = new File(activity.getFilesDir(), CopyFolder.PRIVATE).toPath();
            name = waiting != null && waiting.matches(CopyFolder.NAME) ? waiting : null;
        }

        /** Whose folder is being chosen, for a window that is made again meanwhile. */
        String waiting() { return name; }

        void moved(String path) { if (ASK.equals(path)) ask(); }

        void ask() {
            Path request = new File(activity.getFilesDir(), ASK).toPath();
            if (!Files.exists(request) || activity.isFinishing() || !activity.hasWindowFocus()) return;
            String asked;
            try {
                asked = Files.size(request) > 64 ? "" : new String(Files.readAllBytes(request), StandardCharsets.US_ASCII);
                Files.delete(request);
            } catch (IOException gone) {
                return;
            }
            if (!asked.matches(CopyFolder.NAME)) return;
            name = asked;
            Intent choose = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                    .addFlags(GRANT | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
            try {
                activity.startActivityForResult(choose, REQUEST);
            } catch (RuntimeException unavailable) {
                CopyFolder.say(folder, asked, "failed", System.currentTimeMillis());
                name = null;
            }
        }

        void result(int id, int code, Intent data) {
            if (id != REQUEST || name == null) return;
            String mine = name;
            name = null;
            Uri tree = code == Activity.RESULT_OK && data != null ? data.getData() : null;
            if (tree == null) return;
            try {
                if (!ContentResolver.SCHEME_CONTENT.equals(tree.getScheme()) || !DocumentsContract.isTreeUri(tree)) return;
                activity.getContentResolver().takePersistableUriPermission(tree, GRANT);
                Files.createDirectories(folder);
                // what is said of the folder before it says nothing of this one
                Files.deleteIfExists(folder.resolve(mine + ".state"));
                new CopyFolder.Note(tree.toString(), label(tree)).write(folder, mine);
            } catch (IOException | RuntimeException refused) {
                CopyFolder.say(folder, mine, "failed", System.currentTimeMillis());
            }
        }

        /** "Documents/GrinSight" of "primary:Documents/GrinSight". */
        static String label(Uri tree) {
            String id = DocumentsContract.getTreeDocumentId(tree);
            String path = id.substring(id.indexOf(':') + 1);
            return path.isEmpty() ? id : path;
        }
    }

    /** The chosen folder through its provider. */
    @TargetApi(24)
    static final class Tree implements CopyFolder.Place {
        private final ContentResolver resolver;
        private final Uri tree;
        private final String root;

        Tree(ContentResolver resolver, Uri tree) {
            this.resolver = resolver;
            this.tree = tree;
            root = DocumentsContract.getTreeDocumentId(tree);
        }

        private Uri uri(String id) { return DocumentsContract.buildDocumentUriUsingTree(tree, id); }

        @Override public String find(String name) throws IOException {
            Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, root);
            // most providers do not filter by a name, so it is compared here
            try (Cursor rows = resolver.query(children, new String[] {Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME}, null, null, null)) {
                if (rows == null) throw new IOException("no list");
                while (rows.moveToNext()) if (name.equals(rows.getString(1))) return rows.getString(0);
            } catch (IllegalArgumentException absent) {
                throw new SecurityException(absent);
            }
            return null;
        }

        @Override public String create(String name) throws IOException {
            Uri made;
            try {
                made = DocumentsContract.createDocument(resolver, uri(root), "application/octet-stream", name);
            } catch (FileNotFoundException absent) {
                throw new SecurityException(absent);
            }
            return made == null ? null : DocumentsContract.getDocumentId(made);
        }

        @Override public InputStream read(String id) throws IOException { return resolver.openInputStream(uri(id)); }

        @Override public OutputStream write(String id) throws IOException { return resolver.openOutputStream(uri(id), "wt"); }

        @Override public boolean renames(String id) throws IOException {
            try (Cursor row = resolver.query(uri(id), new String[] {Document.COLUMN_FLAGS}, null, null, null)) {
                return row != null && row.moveToFirst() && (row.getInt(0) & Document.FLAG_SUPPORTS_RENAME) != 0;
            }
        }

        @Override public String rename(String id, String name) throws IOException {
            Uri renamed = DocumentsContract.renameDocument(resolver, uri(id), name);
            // some providers rename and say nothing
            return renamed == null ? find(name) : DocumentsContract.getDocumentId(renamed);
        }

        @Override public void delete(String id) throws IOException {
            if (!DocumentsContract.deleteDocument(resolver, uri(id))) throw new IOException("not deleted");
        }
    }
}
