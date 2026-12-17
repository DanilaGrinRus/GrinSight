package org.grinsight.fly;

import java.io.IOException;
import java.util.function.BooleanSupplier;
import java.util.function.LongConsumer;

/** Establishes the new window's ordering barrier. Only this harmless marker can be retried. */
final class HostAttachment {
    private HostAttachment() {}
    interface Barrier { void write() throws IOException; }

    /** Retry the local listener, never the wallet request that was interrupted. */
    static void listen(BooleanSupplier stopping, Barrier serve, LongConsumer wait) {
        long millis = 250;
        while (!stopping.getAsBoolean()) {
            try {
                serve.write();
                return;
            } catch (IOException unavailable) {
                if (stopping.getAsBoolean()) return;
                wait.accept(millis);
                millis = Math.min(2000, millis * 2);
            }
        }
    }

    static void attach(boolean running, Runnable replace, Barrier barrier) throws IOException {
        if (running) {
            try {
                barrier.write();
                return;
            } catch (IOException lostDuringAttach) {
                // The old child may exit between the liveness check and the write.
            }
        }
        replace.run();
        barrier.write();
    }
}
