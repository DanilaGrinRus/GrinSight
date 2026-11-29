package org.grinsight.fly;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.os.Build;
import android.widget.Toast;
import java.io.IOException;

/** Only PackageInstaller, using our pending intent, reports to this receiver. */
public final class UpdateInstallResult extends BroadcastReceiver {
    static final String ACTION = "org.grinsight.fly.UPDATE_INSTALL_RESULT";

    @Override
    public void onReceive(Context context, Intent result) {
        if (!ACTION.equals(result.getAction())) return;
        int id = result.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1);
        if (id < 0) return;
        int status = result.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = Build.VERSION.SDK_INT >= 33
                    ? result.getParcelableExtra(Intent.EXTRA_INTENT, Intent.class)
                    : result.getParcelableExtra(Intent.EXTRA_INTENT);
            try {
                if (confirm != null && FlyActivity.confirmUpdate(confirm)) return;
            } catch (RuntimeException unavailable) {
                // The foreground window closed before the handoff.
            }
            record(context, id, "failed");
            try {
                context.getPackageManager().getPackageInstaller().abandonSession(id);
            } catch (RuntimeException unavailable) {
                // The session may already have finished in the system.
            }
        } else if (status == PackageInstaller.STATUS_SUCCESS) {
            record(context, id, "success");
        } else if (status == PackageInstaller.STATUS_FAILURE_ABORTED) {
            record(context, id, "cancelled");
        } else {
            record(context, id, "failed");
        }
    }

    private static void record(Context context, int id, String value) {
        try {
            if (!"pending".equals(UpdateInstall.status(context, id))) return;
            UpdateInstall.recordStatus(context, id, value);
        } catch (IOException unavailable) {
            if ("failed".equals(value)) {
                Toast.makeText(context, failureText(context), Toast.LENGTH_LONG).show();
            }
        }
    }

    private static String failureText(Context context) {
        switch (context.getResources().getConfiguration().getLocales().get(0).getLanguage()) {
            case "ru": return "Android не смог установить обновление GrinSight.";
            case "de": return "Android konnte das GrinSight-Update nicht installieren.";
            case "fr": return "Android n’a pas pu installer la mise à jour de GrinSight.";
            case "zh": return "Android 无法安装 GrinSight 更新。";
            case "ko": return "Android에서 GrinSight 업데이트를 설치하지 못했습니다.";
            case "ja": return "Android は GrinSight の更新をインストールできませんでした。";
            default: return "Android could not install the GrinSight update.";
        }
    }
}
