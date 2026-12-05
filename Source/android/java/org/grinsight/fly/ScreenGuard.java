package org.grinsight.fly;

import android.os.FileObserver;
import android.view.Choreographer;
import android.view.WindowManager;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;

/**
 * Whether the window may be captured. It may not, unless the window itself
 * has left one file in the app's private folder: it does so only while the
 * owner has allowed screenshots and nothing secret is shown. Anything else -
 * no file, a file that cannot be read, a paused activity - keeps the window
 * closed to screenshots, screen recording and the list of recent apps.
 *
 * The window is told when it is closed: after the flag is set and the window
 * manager has had frames to take it, a second file says so. The window keeps
 * its own cover over a secret until it reads that file, so the word has to be
 * true whenever the file exists: it is written only after the flag is set,
 * and taken away before the flag is cleared.
 */
final class ScreenGuard {
    private static final String MARK = "screens-open";
    /** The word to the window that it is closed to capture (screen_guard.rs). */
    private static final String CLOSED = "screens-closed";
    /** Frames between setting the flag and saying so: the next traversal hands the flags to the window manager. */
    private static final int FRAMES = 3;

    private final FlyActivity activity;
    private final File files;
    private FileObserver observer;
    /** Counts the looks at the mark: a word asked for by an older look is not written. */
    private int look;

    ScreenGuard(FlyActivity activity) {
        this.activity = activity;
        files = activity.getFilesDir();
    }

    /**
     * Before the first surface exists: closed. The wallet starts on the page
     * of its password, and a mark left by a run that was killed while the
     * window was open must not open that page. The word of an earlier run
     * that the window is closed is not this window's word.
     */
    void start() {
        try {
            new File(files, MARK).delete();
            new File(files, CLOSED).delete();
        } catch (SecurityException refused) {
            // apply() reads the same files and keeps the window closed if it cannot
        }
        apply();
    }

    void resume() {
        observer = new FileObserver(files.getAbsolutePath(),
                FileObserver.MOVED_TO | FileObserver.CREATE | FileObserver.DELETE | FileObserver.MOVED_FROM) {
            @Override public void onEvent(int event, String path) {
                if (MARK.equals(path)) activity.runOnUiThread(() -> { if (observer == this) apply(); });
            }
        };
        observer.startWatching();
        // what changed while nobody was watching
        apply();
    }

    void pause() {
        if (observer != null) observer.stopWatching();
        observer = null;
        look++;
        activity.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
    }

    /** On the thread of the window only: every change of the flag and of the word is made here, in order. */
    private void apply() {
        look++;
        final int mine = look;
        final File closed = new File(files, CLOSED);
        boolean open;
        try {
            // The word is taken back before the mark is read. The window reads the
            // word only after it removed the mark, so a word it finds was given
            // while the flag was set, and the flag is cleared here only when the
            // mark is still seen after the word is gone. A word that cannot be
            // taken back stays true: the window stays closed.
            if (closed.exists() && !closed.delete()) {
                open = false;
            } else {
                open = new File(files, MARK).isFile();
            }
        } catch (SecurityException refused) {
            open = false;
        }
        if (open) {
            activity.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
            return;
        }
        activity.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        afterFrames(FRAMES, () -> {
            // a later look decides anew, and says so itself
            if (mine != look) return;
            if ((activity.getWindow().getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE) == 0) return;
            say(closed);
        });
    }

    private static void afterFrames(final int frames, final Runnable then) {
        Choreographer.getInstance().postFrameCallback(time -> {
            if (frames > 1) afterFrames(frames - 1, then); else then.run();
        });
    }

    /** One finished file, moved into place. A word that cannot be written is not given: the window keeps its cover. */
    private void say(File closed) {
        File draft = new File(files, CLOSED + ".tmp");
        try {
            try (FileOutputStream out = new FileOutputStream(draft)) {
                out.write('1');
            }
            if (!draft.renameTo(closed)) draft.delete();
        } catch (IOException | SecurityException refused) {
            draft.delete();
        }
    }
}
