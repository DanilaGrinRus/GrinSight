package org.grinsight.fly;

import java.io.IOException;
import java.io.OutputStream;

/** Publish only complete network logs. Other exports use the document picker. */
final class LogDownload {
    private LogDownload() {}
    static boolean applies(int sdk, String name, String type) {
        return sdk >= 29 && "grinsight-network.txt".equals(name) && "text/plain".equals(type);
    }

    interface Store<T> {
        T create();
        OutputStream open(T target) throws IOException;
        boolean publish(T target);
        void discard(T target);
    }

    static <T> boolean save(Store<T> store, byte[] bytes) {
        if (bytes.length == 0) return false;
        T target = null;
        try {
            target = store.create();
            if (target == null) return false;
            try (OutputStream out = store.open(target)) {
                if (out == null) return false;
                out.write(bytes);
            }
            if (!store.publish(target)) return false;
            target = null;
            return true;
        } catch (IOException | RuntimeException unavailable) {
            return false;
        } finally {
            if (target != null) {
                try { store.discard(target); } catch (RuntimeException ignored) {}
            }
        }
    }
}
