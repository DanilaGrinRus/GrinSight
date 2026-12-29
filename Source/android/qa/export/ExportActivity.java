package org.grinsight.fly;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Same export lifecycle as FlyActivity, without native code, a service or a wallet. */
public final class ExportActivity extends Activity {
    static volatile ExportActivity front;
    volatile int request;
    volatile String picker;
    volatile Intent document;
    volatile boolean selectingPair;
    volatile boolean hold;
    private FileExports exports;
    CopyTree.Picker copies;
    /** Where the system's window of folders opens, for a test only. */
    volatile android.net.Uri begin;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        // Exercise the Android 8/9 two-step save flow even on API 29+.
        exports = new FileExports(this, false);
        exports.start(saved);
        copies = new CopyTree.Picker(this, saved == null ? null : saved.getString(CopyTree.ASK));
    }

    @Override protected void onResume() {
        super.onResume();
        exports.resume();
        front = this;
    }

    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused && exports != null) exports.focused();
    }

    @Override protected void onPause() {
        front = null;
        exports.pause();
        super.onPause();
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        exports.save(state);
        if (copies.waiting() != null) state.putString(CopyTree.ASK, copies.waiting());
    }

    @Override protected void onDestroy() {
        exports.destroy();
        super.onDestroy();
    }

    @Override public void startActivityForResult(Intent intent, int id) {
        if (hold && android.provider.MediaStore.ACTION_IMAGE_CAPTURE.equals(intent.getAction())) {
            document = intent;
            request = id;
            return;
        }
        if (Intent.ACTION_CREATE_DOCUMENT.equals(intent.getAction())
                || Intent.ACTION_OPEN_DOCUMENT.equals(intent.getAction())) {
            selectingPair = Intent.ACTION_OPEN_DOCUMENT.equals(intent.getAction())
                    && !intent.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false);
            picker = intent.getComponent().getPackageName();
            request = id;
            // Only for deterministic late callbacks while testing recreation.
            if (hold) return;
        }
        if (Intent.ACTION_OPEN_DOCUMENT_TREE.equals(intent.getAction())) {
            request = id;
            if (begin != null) intent.putExtra(android.provider.DocumentsContract.EXTRA_INITIAL_URI, begin);
        }
        super.startActivityForResult(intent, id);
    }

    @Override protected void onActivityResult(int id, int code, Intent data) {
        super.onActivityResult(id, code, data);
        if (!hold && code == RESULT_OK) document = data;
        exports.result(id, code, data);
        copies.result(id, code, data);
    }
}
