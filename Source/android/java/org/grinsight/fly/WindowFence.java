package org.grinsight.fly;

/** Access under windowLock. The child handles JSON-RPC calls in input order. */
final class WindowFence {
    private String waiting;
    private String restartReceipt;

    void replace(String marker) {
        waiting = marker;
        restartReceipt = null;
    }
    void replaceForRestart(String marker, String requestId) {
        replace(marker);
        restartReceipt = requestId;
    }
    boolean waiting() { return waiting != null; }
    boolean deliver(String topLevelStringId) {
        if (waiting == null) return true;
        if (waiting.equals(topLevelStringId)) waiting = null;
        return false;
    }
    String takeRestartReceipt() {
        if (waiting != null) return null;
        String id = restartReceipt;
        restartReceipt = null;
        return id;
    }
}
