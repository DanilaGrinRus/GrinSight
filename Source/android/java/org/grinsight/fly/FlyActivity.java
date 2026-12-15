package org.grinsight.fly;

import android.app.NativeActivity;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.view.WindowManager;
import java.lang.ref.WeakReference;

/**
 * The window: Slint draws it from libfly_ui.so. Before it, the core service
 * is started; the window connects to the wallet process the service keeps.
 */
public class FlyActivity extends NativeActivity {
    private static WeakReference<FlyActivity> active = new WeakReference<>(null);
    private ContactCardIntents contactCards;
    private FileExports exports;
    private ScreenGuard screens;

    @Override
    protected void onCreate(Bundle state) {
        contactCards = new ContactCardIntents(this);
        if (state == null) contactCards.start(getIntent());
        exports = new FileExports(this);
        exports.start(state);
        // Install before NativeActivity can create a surface holding wallet words.
        // The window stays closed to screenshots unless the owner allowed them
        // and the window says nothing secret is shown (ScreenGuard).
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        if (Build.VERSION.SDK_INT >= 33) setRecentsScreenshotEnabled(false);
        screens = new ScreenGuard(this);
        screens.start();
        Intent core = new Intent(this, CoreService.class);
        if (Build.VERSION.SDK_INT >= 26) {
            startForegroundService(core);
        } else {
            startService(core);
        }
        if (Build.VERSION.SDK_INT >= 33) {
            // the notice that the wallet is open; the service runs without it too
            requestPermissions(new String[] {"android.permission.POST_NOTIFICATIONS"}, 1);
        }
        super.onCreate(state);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        contactCards.open(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        active = new WeakReference<>(this);
        contactCards.resume();
        exports.resume();
        screens.resume();
    }

    @Override
    public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused && exports != null) exports.focused();
    }

    @Override
    protected void onPause() {
        screens.pause();
        contactCards.pause();
        exports.pause();
        if (active.get() == this) active.clear();
        super.onPause();
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        exports.save(state);
    }

    @Override
    protected void onActivityResult(int request, int code, Intent data) {
        super.onActivityResult(request, code, data);
        exports.result(request, code, data);
    }

    @Override
    protected void onDestroy() {
        exports.destroy();
        if (isFinishing()) contactCards.finish();
        super.onDestroy();
    }

    static boolean confirmUpdate(Intent approval) {
        FlyActivity activity = active.get();
        if (activity == null || activity.isFinishing() || activity.isDestroyed()) return false;
        activity.startActivity(approval);
        return true;
    }
}
