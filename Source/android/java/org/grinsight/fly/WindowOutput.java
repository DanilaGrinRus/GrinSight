package org.grinsight.fly;

import java.io.IOException;
import java.io.OutputStream;
import java.util.function.BooleanSupplier;

/** Serializes replies to one window without holding the service's selection lock. */
final class WindowOutput {
    interface Frame { void writeTo(OutputStream target) throws IOException; }

    private final OutputStream target;

    WindowOutput(OutputStream target) {
        this.target = target;
    }

    synchronized void write(Frame frame, BooleanSupplier stillCurrent) throws IOException {
        if (!stillCurrent.getAsBoolean()) return;
        frame.writeTo(target);
        target.write('\n');
        target.flush();
    }
}
