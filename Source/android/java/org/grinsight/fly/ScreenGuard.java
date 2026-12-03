package org.grinsight.fly;

import android.os.FileObserver;
import android.view.WindowManager;
import java.io.File;

/**
 * Whether the window may be captured. It may not, unless the window itself
 * has left one file in the app's private folder: it does so only while the
 * owner has allowed screenshots and nothing secret is shown. Anything else -
 * no file, a file that cannot be read, a paused activity - keeps the window
 * closed to screenshots, screen recording and the list of recent apps.
 */
final class ScreenGuard {
    private static final String MARK = "screens-open";

    private final FlyActivity activity;
    private final File files;
    private FileObserver observer;

    ScreenGuard(FlyActivity activity) {
        this.activity = activity;
        files = activity.getFilesDir();
    }

    /**
     * Before the first surface exists: closed. The wallet starts on the page
     * of its password, and a mark left by a run that was killed while the
     * window was open must not open that page.
     */
    void start() {
        try {
            new File(files, MARK).delete();
        } catch (SecurityException refused) {
            // apply() reads the same file and keeps the window closed if it cannot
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
    }

    private void apply() {
        boolean open;
        try {
            open = new File(files, MARK).isFile();
        } catch (SecurityException refused) {
            open = false;
        }
        if (open) {
            activity.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
        } else {
            activity.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        }
    }
}
