package org.grinsight.fly;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import java.io.FileNotFoundException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;

/**
 * Temporary camera output. Only one exact URI is granted to the system
 * camera. The URI never supplies a filesystem path. No wallet files can
 * be opened through this provider.
 */
public final class BoardPhotoCapture extends ContentProvider {
    private static Uri grant;
    private static Path output;

    static synchronized Uri begin(Context context, Path folder) {
        String name = folder.getFileName().toString();
        if (!PhotoSource.validDirectory(name)
                || !folder.equals(context.getFilesDir().toPath().resolve(name))
                || !Files.isDirectory(folder, LinkOption.NOFOLLOW_LINKS)
                || grant != null) throw new IllegalStateException("Camera unavailable");
        output = folder.resolve("capture.jpg");
        grant = new Uri.Builder().scheme("content")
                .authority(context.getPackageName() + ".boardcamera")
                .appendPath(name).appendPath("capture.jpg").build();
        return grant;
    }

    static synchronized void end(Context context, Uri uri) {
        if (uri == null || !uri.equals(grant)) return;
        grant = null;
        output = null;
        context.revokeUriPermission(uri, android.content.Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                | android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION);
    }

    @Override public boolean onCreate() { return true; }

    @Override public String getType(Uri uri) {
        synchronized (BoardPhotoCapture.class) {
            return uri.equals(grant) ? "image/jpeg" : null;
        }
    }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        synchronized (BoardPhotoCapture.class) {
            if (!uri.equals(grant) || output == null || Files.isSymbolicLink(output)
                    || !("r".equals(mode) || "w".equals(mode) || "wt".equals(mode)
                         || "rw".equals(mode) || "rwt".equals(mode))) {
                throw new FileNotFoundException("No capture pending");
            }
            return ParcelFileDescriptor.open(output.toFile(), ParcelFileDescriptor.parseMode(mode));
        }
    }

    @Override public Cursor query(Uri uri, String[] columns, String filter, String[] args, String order) {
        return null;
    }
    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri uri, ContentValues values, String filter, String[] args) {
        throw new UnsupportedOperationException();
    }
    @Override public int delete(Uri uri, String filter, String[] args) { throw new UnsupportedOperationException(); }
}
