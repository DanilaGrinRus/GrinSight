package org.grinsight.qa;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.Set;
import java.util.concurrent.ConcurrentSkipListSet;

/** Test-only loopback-to-emulator-host bridge. All uplink sockets use Android's normal app UID and route. */
final class TestRelayBridge implements AutoCloseable {
    private final ServerSocket listener;
    private final int hostPort;
    private final Set<String> usedAddresses = new ConcurrentSkipListSet<>();

    TestRelayBridge(int hostPort) throws IOException {
        if (hostPort < 1024 || hostPort > 65535) throw new IllegalArgumentException("bad fixture port");
        this.hostPort = hostPort;
        listener = new ServerSocket(37481, 16, InetAddress.getByName("127.0.0.1"));
        daemon(() -> {
            while (!listener.isClosed()) {
                try {
                    Socket incoming = listener.accept();
                    daemon(() -> proxy(incoming));
                } catch (IOException ignored) {
                    break;
                }
            }
        });
    }

    private void proxy(Socket local) {
        try (local; Socket remote = new Socket("10.0.2.2", hostPort)) {
            // Closing either direction wakes the other on a real radio transition.
            daemon(() -> {
                try { pipe(remote, local, null); }
                catch (IOException ignored) {}
                finally { try { local.close(); } catch (IOException ignored) {} }
            });
            pipe(local, remote, remote.getLocalAddress().getHostAddress());
        } catch (IOException ignored) {}
    }

    private void pipe(Socket from, Socket to, String uplink) throws IOException {
        InputStream in = from.getInputStream();
        OutputStream out = to.getOutputStream();
        byte[] buffer = new byte[8192];
        for (int n; (n = in.read(buffer)) != -1;) {
            out.write(buffer, 0, n);
            if (uplink != null && n > 0) usedAddresses.add(uplink);
        }
    }

    String addresses() { return String.join(",", usedAddresses); }
    @Override public void close() throws IOException { listener.close(); }

    private static void daemon(Runnable work) {
        Thread thread = new Thread(work, "qa-loopback-relay");
        thread.setDaemon(true);
        thread.start();
    }
}
