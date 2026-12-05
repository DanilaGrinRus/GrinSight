package org.grinsight.qa;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import org.grinsight.fly.CoreService;

/** Own the foreground during synthetic profile setup without opening a wallet RPC client. */
public final class SetupActivity extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        startForegroundService(new Intent(this, CoreService.class));
    }
}
