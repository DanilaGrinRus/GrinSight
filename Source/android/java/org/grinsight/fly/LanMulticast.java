package org.grinsight.fly;

/** One outstanding status query per tick. Methods are called under the host lock. */
final class LanMulticast {
    static final String PREFIX = "core-lan-discovery-";
    interface Filter { void allow(boolean listening); }
    private final Filter filter;
    private String pending;

    LanMulticast(Filter filter) { this.filter = filter; }

    String query(String nonce) {
        if (pending != null) filter.allow(false);
        pending = PREFIX + nonce;
        return pending;
    }

    void answer(String id, boolean listening) {
        if (!id.equals(pending)) return;
        pending = null;
        filter.allow(listening);
    }

    void stop() {
        pending = null;
        filter.allow(false);
    }
}
