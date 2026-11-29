package org.grinsight.fly;

import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.os.Build;
import android.util.AtomicFile;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/** Transfers the verified APK into Android's own user-confirmed install flow. */
final class UpdateInstall {
    private static final String PREFIX = "GrinSight-";
    private static final String SUFFIX = "-android-arm64.apk";
    private static final String STATUS_PREFIX = "grinsight-update-status-";

    static synchronized int start(Context context, String path, String digest) throws IOException {
        File data = context.getFilesDir();
        File root = new File(data, "updates");
        File apk = new File(path).getAbsoluteFile();
        String name = apk.getName();
        if (!name.startsWith(PREFIX) || !name.endsWith(SUFFIX)
                || name.length() <= PREFIX.length() + SUFFIX.length()) {
            throw new IOException("invalid update file");
        }
        String version = name.substring(PREFIX.length(), name.length() - SUFFIX.length());
        String folder = "verified-" + version + "-android-arm64";
        File staged = new File(root, folder);
        File canonical = new File(new File(new File(data.getCanonicalFile(), "updates"), folder), name);
        if (!(apk.equals(new File(staged, name)) || apk.equals(canonical))
                || !canonical.equals(apk.getCanonicalFile()) || !apk.isFile()) {
            throw new IOException("invalid update path");
        }
        long size = apk.length();
        if (size <= 0 || size > InstallPayload.MAX_BYTES || !digest.matches("[a-f0-9]{64}")) {
            throw new IOException("invalid update file");
        }
        if (!context.getPackageManager().canRequestPackageInstalls()) {
            throw new SecurityException("installation permission is disabled");
        }
        PackageInstaller installer = context.getPackageManager().getPackageInstaller();
        if (!installer.getMySessions().isEmpty()) {
            throw new IllegalStateException("an update is already pending");
        }
        PackageInstaller.SessionParams parameters =
                new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        parameters.setAppPackageName(context.getPackageName());
        parameters.setSize(size);
        if (Build.VERSION.SDK_INT >= 31) {
            parameters.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED);
        }
        int id = installer.createSession(parameters);
        boolean committed = false;
        try (PackageInstaller.Session session = installer.openSession(id)) {
            statusFile(context, id).delete();
            try (FileInputStream input = new FileInputStream(apk);
                 OutputStream output = session.openWrite("base.apk", 0, size)) {
                InstallPayload.copy(input, output, size, digest);
                session.fsync(output);
            }
            Intent result = new Intent(context, UpdateInstallResult.class);
            result.setAction(UpdateInstallResult.ACTION);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT;
            if (Build.VERSION.SDK_INT >= 31) flags |= PendingIntent.FLAG_MUTABLE;
            PendingIntent notice = PendingIntent.getBroadcast(context, id, result, flags);
            session.commit(notice.getIntentSender());
            committed = true;
            return id;
        } finally {
            if (!committed) installer.abandonSession(id);
        }
    }

    private static AtomicFile statusFile(Context context, int session) {
        if (session < 0) throw new IllegalArgumentException("invalid update session");
        return new AtomicFile(new File(context.getCacheDir(), STATUS_PREFIX + session));
    }

    static String status(Context context, int session) throws IOException {
        try {
            String value = new String(statusFile(context, session).readFully(), StandardCharsets.US_ASCII);
            switch (value) {
                case "success":
                case "cancelled":
                case "failed": return value;
                default: throw new IOException("invalid update status");
            }
        } catch (FileNotFoundException pending) {
            return "pending";
        }
    }

    static void recordStatus(Context context, int session, String status) throws IOException {
        AtomicFile file = statusFile(context, session);
        FileOutputStream stream = file.startWrite();
        try {
            stream.write(status.getBytes(StandardCharsets.US_ASCII));
            file.finishWrite(stream);
        } catch (IOException failure) {
            file.failWrite(stream);
            throw failure;
        }
    }

    private UpdateInstall() {}
}
