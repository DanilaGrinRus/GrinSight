package org.grinsight.fly;

import java.io.InputStream;
import java.nio.charset.StandardCharsets;

final class HostFrameTest {
    public static void main(String[] args) throws Exception {
        HostFrame frame = new HostFrame(4096);
        InputStream stream = new java.io.ByteArrayInputStream("1234\n12345\nok\ncut".getBytes(StandardCharsets.US_ASCII));
        assert HostFrame.readLine(stream, frame, 4) == 4 && frame.size() == 4;
        assert HostFrame.readLine(stream, frame, 4) > 4 && frame.size() == 0;
        assert HostFrame.readLine(stream, frame, 4) == 2 && frame.toString("US-ASCII").equals("ok");
        assert HostFrame.readLine(stream, frame, 4) == -1 && frame.size() == 0;
        frame.write("{\"id\":1,\"jsonrpc\":\"2.0\",\"result\":{\"mnemonic\":\"test marker\",\"method\":\"paycore.event\"}}"
                .getBytes(StandardCharsets.UTF_8));
        assert !frame.isWalletEvent();
        InputStream old = frame.readBuffer();
        frame.reset();
        for (int b; (b = old.read()) >= 0;) assert b == 0;
        frame.write("{\"jsonrpc\":\"2.0\",\"method\":\"paycore.event\",\"params\":{\"source\":\"board\"}}"
                .getBytes(StandardCharsets.UTF_8));
        assert frame.isWalletEvent();
        assert !frame.isChainEvent();
        for (String params : new String[] {"{\"source\":\"chain\",\"event\":{}}", "{\"event\":{},\"source\":\"chain\"}"}) {
            frame.reset();
            frame.write(("{\"jsonrpc\":\"2.0\",\"method\":\"paycore.event\",\"params\":" + params + "}").getBytes(StandardCharsets.UTF_8));
            assert frame.isChainEvent();
        }
        InputStream last = frame.readBuffer();
        frame.close();
        for (int b; (b = last.read()) >= 0;) assert b == 0;
    }
}
