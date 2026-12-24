package org.grinsight.fly;

import java.util.HashSet;

public final class GenesisPowerTest {
    private static final class FakeSink implements GenesisPower.Sink {
        long acquiredMillis;
        int holds;
        boolean held;
        GenesisPower.Progress notice;
        @Override public void hold(long timeoutMillis) { acquiredMillis = timeoutMillis; holds++; held = true; }
        @Override public void release() { held = false; }
        @Override public void notice(GenesisPower.Progress progress) { notice = progress; }
    }

    private static void check(boolean ok) { if (!ok) throw new AssertionError(); }

    public static void main(String[] args) {
        FakeSink sink = new FakeSink();
        GenesisPower power = new GenesisPower(sink);
        String first = power.request(0);
        check(first != null);
        check(power.request(GenesisPower.POLL_MILLIS) == null);
        check(!power.accepts("other request", 1));
        check(power.accepts(first, 2));
        power.observed(new GenesisPower.Progress("checking", true, 100, 120));
        check(sink.held && sink.holds == 1 && sink.acquiredMillis == GenesisPower.WAKE_MILLIS);
        check(sink.acquiredMillis > GenesisPower.POLL_MILLIS && sink.acquiredMillis <= 60_000);
        check(sink.notice.verified == 100 && sink.notice.target == 120);
        String second = power.request(GenesisPower.POLL_MILLIS);
        check(power.accepts(second, GenesisPower.POLL_MILLIS));
        power.observed(new GenesisPower.Progress("checking", true, 105, 120));
        check(sink.holds == 2 && sink.notice.verified == 105);
        power.observed(new GenesisPower.Progress("checking", false, 106, 120));
        check(!sink.held && sink.notice.verified == 106 && !sink.notice.active);
        power.observed(new GenesisPower.Progress("migrating", true, 50, 115));
        check(sink.held && sink.notice.stage.equals("migrating"));
        String outstanding = power.request(30_000);
        power.stop();
        check(!sink.held && sink.notice == null && !power.accepts(outstanding, 30_001));
        String obsolete = power.request(31_000);
        check(!power.accepts(obsolete, 61_000));
        check(!sink.held);
        power.observed(new GenesisPower.Progress("checking", true, 108, 120));
        check(sink.held);
        String dropped = power.request(62_000);
        String replacement = power.request(92_000);
        check(!sink.held && sink.notice == null);
        check(replacement != null && !power.accepts(dropped, 92_001));
        check(power.accepts(replacement, 92_002));
        HashSet<String> translations = new HashSet<>();
        for (String language : new String[] {"en", "ru", "de", "fr", "zh", "ko", "ja", "tr", "es"}) {
            String shown = GenesisNotice.text(language, new GenesisPower.Progress("checking", true, 112, 145));
            check(shown.contains("112 / ~145") && translations.add(shown));
            check(!GenesisNotice.text(language, new GenesisPower.Progress("migrating", false, 112, -1)).contains(" / ~"));
        }
        System.out.println("genesis wake lease, verified progress, pause, stop and stale receipts: passed");
    }
}
