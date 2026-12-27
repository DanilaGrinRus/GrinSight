package org.grinsight.fly;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.PipedInputStream;
import java.io.PipedOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.BooleanSupplier;

/** A window that reads nothing for a while, as Android freezes one, stays connected. */
public final class WindowOutputTest {
    private static final BooleanSupplier YES = () -> true;

    private static byte[] bytes(String text) { return text.getBytes(StandardCharsets.UTF_8); }

    private static void check(boolean good, String what) { if (!good) throw new AssertionError(what); }

    public static void main(String[] args) throws Exception {
        frozenWindowStaysConnected();
        staleLinesAreNotWritten();
        tooManyAnswersDisconnect();
        closingWipesWhatWaits();
        aLongAnswerCostsNoEvent();
        System.out.println("window output of a frozen window: passed");
    }

    private static void frozenWindowStaysConnected() throws Exception {
        PipedOutputStream socket = new PipedOutputStream();
        PipedInputStream window = new PipedInputStream(socket, 1024);
        AtomicBoolean lost = new AtomicBoolean();
        WindowOutput output = new WindowOutput(socket, () -> lost.set(true), 1 << 20);
        String chain = "{\"chain\":\"" + "x".repeat(200) + "\"}";
        long started = System.nanoTime();
        // A sync goes on for hours while the window is frozen.
        for (int i = 0; i < 20_000; i++) output.write(bytes(chain), WindowOutput.Kind.CHAIN_EVENT, YES);
        output.write(bytes("{\"event\":1}"), WindowOutput.Kind.EVENT, YES);
        output.write(bytes("{\"id\":1}"), WindowOutput.Kind.ANSWER, YES);
        check(TimeUnit.NANOSECONDS.toSeconds(System.nanoTime() - started) < 5, "the wallet waited for the window");
        Thread.sleep(5_500); // the time after which the window used to be cut off
        check(!lost.get(), "a frozen window was disconnected");
        BufferedReader reader = new BufferedReader(new InputStreamReader(window, StandardCharsets.UTF_8));
        int kept = 0;
        long missed = 0;
        boolean event = false;
        while (true) {
            String line = reader.readLine();
            if (line.equals(chain)) kept++;
            else if (line.contains("host.events_dropped")) missed += Long.parseLong(line.replaceAll("[^0-9]", " ").trim().replaceAll(".* ", ""));
            else if (line.equals("{\"event\":1}")) event = true;
            else { check(line.equals("{\"id\":1}"), "a broken line: " + line); break; }
        }
        check(event, "an event was lost to the events of the chain");
        check(kept > 0 && kept + missed == 20_000, "kept " + kept + ", counted " + missed);
        output.close();
    }

    private static void staleLinesAreNotWritten() throws Exception {
        CountDownLatch done = new CountDownLatch(1);
        ByteArrayOutputStream target = new ByteArrayOutputStream() {
            @Override public void flush() { if (toString().endsWith("3\n")) done.countDown(); }
        };
        WindowOutput output = new WindowOutput(target, () -> {}, 1024);
        output.write(bytes("1"), WindowOutput.Kind.ANSWER, YES);
        output.write(bytes("2"), WindowOutput.Kind.ANSWER, () -> false);
        output.write(bytes("3"), WindowOutput.Kind.ANSWER, YES);
        check(done.await(5, TimeUnit.SECONDS), "the last line was not written");
        check(target.toString().equals("1\n3\n"), "a line of the replaced wallet process was written");
        output.close();
    }

    private static final class Stuck extends OutputStream {
        final CountDownLatch entered = new CountDownLatch(1);
        final CountDownLatch free = new CountDownLatch(1);

        @Override public void write(int b) throws IOException {
            entered.countDown();
            try { free.await(); } catch (InterruptedException e) { throw new IOException(e); }
        }
    }

    private static void tooManyAnswersDisconnect() throws Exception {
        Stuck target = new Stuck();
        CountDownLatch lost = new CountDownLatch(1);
        WindowOutput output = new WindowOutput(target, lost::countDown, 100);
        output.write(new byte[80], WindowOutput.Kind.ANSWER, YES);
        check(target.entered.await(5, TimeUnit.SECONDS), "nothing was written");
        output.write(new byte[80], WindowOutput.Kind.ANSWER, YES);
        check(lost.await(5, TimeUnit.SECONDS), "answers were kept without a limit");
        target.free.countDown();
    }

    private static void aLongAnswerCostsNoEvent() throws Exception {
        Stuck target = new Stuck();
        WindowOutput output = new WindowOutput(target, () -> {}, 16 << 20);
        output.write(new byte[2 * WindowOutput.EVENT_LIMIT], WindowOutput.Kind.ANSWER, YES);
        check(target.entered.await(5, TimeUnit.SECONDS), "nothing was written");
        byte[] event = bytes("needs approval");
        output.write(event, WindowOutput.Kind.EVENT, YES);
        check(event[0] != 0, "a request was dropped behind a long answer");
        output.close();
        for (byte b : event) check(b == 0, "a waiting event was not wiped");
        target.free.countDown();
    }

    private static void closingWipesWhatWaits() throws Exception {
        Stuck target = new Stuck();
        WindowOutput output = new WindowOutput(target, () -> {}, 1024);
        output.write(bytes("first"), WindowOutput.Kind.ANSWER, YES);
        check(target.entered.await(5, TimeUnit.SECONDS), "nothing was written");
        byte[] secret = bytes("words");
        output.write(secret, WindowOutput.Kind.ANSWER, YES);
        output.close();
        for (byte b : secret) check(b == 0, "a waiting answer was not wiped");
        byte[] late = bytes("late");
        output.write(late, WindowOutput.Kind.ANSWER, YES);
        for (byte b : late) check(b == 0, "an answer after the end was not wiped");
        target.free.countDown();
    }
}
