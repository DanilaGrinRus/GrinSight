package org.grinsight.fly;

final class LanMulticastTest {
    public static void main(String[] args) {
        boolean[] held = {false};
        LanMulticast gate = new LanMulticast(value -> held[0] = value);
        String first = gate.query("1");
        gate.answer("window", true);
        assert !held[0];
        gate.answer(first, true);
        assert held[0];
        String missing = gate.query("2");
        String latest = gate.query("3");
        assert !held[0];
        gate.answer(missing, true);
        assert !held[0];
        gate.answer(latest, true);
        assert held[0];
        gate.answer(gate.query("4"), false);
        assert !held[0];
        gate.answer(gate.query("5"), true);
        String beforeRestart = gate.query("6");
        gate.stop();
        gate.answer(beforeRestart, true);
        assert !held[0];
    }
}
