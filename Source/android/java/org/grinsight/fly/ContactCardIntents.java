package org.grinsight.fly;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.os.FileObserver;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;

/** One incoming link awaiting the editor, and a foreground-only share chooser. */
final class ContactCardIntents {
    private static final int LINK_MAX = 1024;
    private static final String OPEN = "contact-card-open";
    private static final String SHARE = "contact-card-share";
    // 0.5.0: a card is shared as the app's own text, without the website
    private static final String CARD = "grinsight:contact?";

    private final FlyActivity activity;
    private final File files;
    private FileObserver observer;

    ContactCardIntents(FlyActivity activity) {
        this.activity = activity;
        files = activity.getFilesDir();
    }

    void start(Intent intent) {
        discard(OPEN);
        discard("contact-card-taking");
        open(intent);
    }

    void open(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) return;
        String link = intent.getDataString();
        if (!asciiLink(link) || !(link.startsWith("grinsight:contact?") || link.startsWith("grinsight://contact?"))) return;

        Path staged = null;
        try {
            staged = Files.createTempFile(files.toPath(), "contact-card-", ".tmp");
            Files.write(staged, link.getBytes(StandardCharsets.US_ASCII));
            Files.move(staged, slot(OPEN), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException ignored) {
            // A failed write leaves the old pending slot untouched.
        } finally {
            if (staged != null) {
                try { Files.deleteIfExists(staged); } catch (IOException ignored) {}
            }
        }
    }

    void resume() {
        discard(SHARE);
        observer = new FileObserver(files.getAbsolutePath(), FileObserver.MOVED_TO) {
            @Override public void onEvent(int event, String path) {
                if (SHARE.equals(path)) activity.runOnUiThread(() -> share(this));
            }
        };
        observer.startWatching();
    }

    void pause() {
        if (observer != null) observer.stopWatching();
        observer = null;
        discard(SHARE);
    }

    void finish() {
        discard(OPEN);
        discard("contact-card-taking");
    }

    private void share(FileObserver sender) {
        // A request from a previous foreground session must never reopen a chooser.
        if (observer != sender || activity.isFinishing() || activity.isDestroyed()) return;
        Path path = slot(SHARE);
        String link;
        try {
            if (Files.size(path) > LINK_MAX) return;
            link = new String(Files.readAllBytes(path), StandardCharsets.US_ASCII);
        } catch (IOException ignored) {
            return;
        } finally {
            discard(SHARE);
        }
        if (!asciiLink(link) || !link.startsWith(CARD)) return;
        Intent send = new Intent(Intent.ACTION_SEND);
        send.setType("text/plain");
        send.putExtra(Intent.EXTRA_TEXT, link);
        try {
            activity.startActivity(Intent.createChooser(send, null));
        } catch (ActivityNotFoundException ignored) {
            // The link is still available through Copy link.
        }
    }

    private Path slot(String name) { return new File(files, name).toPath(); }

    private void discard(String name) {
        try { Files.deleteIfExists(slot(name)); } catch (IOException ignored) {}
    }

    private static boolean asciiLink(String link) {
        if (link == null || link.length() > LINK_MAX) return false;
        for (int i = 0; i < link.length(); i++) {
            char letter = link.charAt(i);
            if (letter < '!' || letter > '~') return false;
        }
        return true;
    }
}
