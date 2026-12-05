package org.grinsight.fly;

import java.nio.charset.StandardCharsets;

final class WindowRequestTest {
    public static void main(String[] args) throws Exception {
        WindowRequest line = new WindowRequest();
        line.write("{\"id\":1,\"jsonrpc\":\"2.0\",\"method\":\"service.restart\",\"params\":{}}".getBytes(StandardCharsets.UTF_8));
        assert line.control() == WindowRequest.Control.RESTART;
        line.reset();
        line.write("{\"jsonrpc\":\"2.0\",\"id\":23,\"method\":\"service.track_payment\",\"params\":{}}".getBytes(StandardCharsets.UTF_8));
        assert line.control() == WindowRequest.Control.TRACK;
        line.reset();
        line.write("{\"id\":4,\"jsonrpc\":\"2.0\",\"method\":\"host.unlock\",\"params\":{\"method\":\"service.restart\"}}".getBytes(StandardCharsets.UTF_8));
        assert line.control() == WindowRequest.Control.NONE;
        line.reset();
        assert line.control() == WindowRequest.Control.NONE;
        for (String incomplete : new String[]{
                "{\"id\":7,\"jsonrpc\":\"2.0\",\"method\":\"service.restart\",\"params\":",
                "{\"id\":07,\"jsonrpc\":\"2.0\",\"method\":\"service.restart\",\"params\":{}}",
                "{\"id\":18446744073709551616,\"jsonrpc\":\"2.0\",\"method\":\"service.restart\",\"params\":{}}"}) {
            line.reset();
            line.write(incomplete.getBytes(StandardCharsets.UTF_8));
            assert line.control() == WindowRequest.Control.NONE;
        }
    }
}
