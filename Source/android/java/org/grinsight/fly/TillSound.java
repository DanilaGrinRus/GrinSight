package org.grinsight.fly;

import android.media.AudioManager;
import android.media.ToneGenerator;
import android.os.Handler;
import android.os.Looper;
import java.io.File;

/** The short sound of the till. The window asks for it with an empty file. */
final class TillSound {
    static final String ASK = "till-sound";
    private static final int MILLIS = 350;

    private TillSound() { }

    /** Heard at the volume the owner gave to notifications; a phone set to silence stays silent. */
    static void ring(File files) {
        if (!new File(files, ASK).delete()) return;
        try {
            ToneGenerator tone = new ToneGenerator(AudioManager.STREAM_NOTIFICATION, ToneGenerator.MAX_VOLUME);
            tone.startTone(ToneGenerator.TONE_PROP_ACK, MILLIS);
            new Handler(Looper.getMainLooper()).postDelayed(tone::release, 2L * MILLIS);
        } catch (RuntimeException unavailable) {
            // the page of the till shows the payment without the sound
        }
    }
}
