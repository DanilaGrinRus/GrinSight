package org.grinsight.fly;

import android.app.ActivityManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.os.Process;
import android.os.SystemClock;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.JsonReader;
import android.util.JsonToken;
import java.io.InputStreamReader;
import java.util.UUID;
import java.io.BufferedInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.function.Function;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Keeps the wallet process (libfly_paycore_host.so) running in its own
 * Android process (":core"), so an open wallet keeps receiving payments and
 * messages while the window is closed. The window talks to it over the
 * abstract local socket "<applicationId>.core"; only this app's own
 * processes are let through (the caller's uid is checked on every
 * connection). Lines go through unchanged, except service requests such as
 * restarting the host and tracking contact payment notifications.
 * Each attachment first suspends access to a running session. Only the
 * host verifies the password. The one thing the service gives the wallet
 * process itself is the device's key for the rollback guard (DeviceKey),
 * as the first line of its input.
 */
public class CoreService extends Service {
    private ConnectivityManager connectivity;
    private final ConnectivityManager.NetworkCallback networkReturn =
            new ConnectivityManager.NetworkCallback() {
        private Network ready;

        @Override public void onLost(Network network) {
            if (network.equals(ready)) ready = null;
        }

        @Override public void onCapabilitiesChanged(Network network, NetworkCapabilities caps) {
            if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) {
                if (network.equals(ready)) ready = null;
                return;
            }
            if (network.equals(ready) || stopping) return;
            // No network identifiers or addresses cross the process boundary.
            try {
                File marker = new File(getFilesDir(), "chain-network-ready");
                if (marker.createNewFile() || marker.setLastModified(System.currentTimeMillis())) {
                    ready = network;
                }
            } catch (IOException | SecurityException ignored) {
                // Normal retries are independent of this hint.
            }
        }
    };

    private static final String CHANNEL = "core";
    private static final String PAYMENT_CHANNEL = "contact-payments";
    // A reply about a listing; one notice, replaced by the next
    private static final String BOARD_CHANNEL = "board-replies";
    private static final String BOARD_TAG = "board-reply";
    private static final String PERSON_CHANNEL = "messages";
    private static final String PERSON_TAG = "person";
    private final PersonNotices personNotices = new PersonNotices();
    private static final int NOTICE_ID = 1;
    /** A request of the window. */
    private static final int MAX_LINE = 1024 * 1024 + 1024;
    /** An answer of the wallet: as much as the window itself takes. */
    private static final int MAX_ANSWER = 8 << 20;

    /** Guards the host process and its input. */
    private final Object lock = new Object();
    /** Guards window selection and ordering. It is never held during socket I/O. */
    private final Object windowLock = new Object();
    private CopyTree copies;
    private java.lang.Process host;
    private OutputStream hostIn;
    private Window client;
    private final WindowFence fence = new WindowFence();
    private final PaymentNotices paymentNotices = new PaymentNotices();
    private InputStream activeOutput;
    private PowerManager.WakeLock genesisWakeLock;
    private WifiManager.MulticastLock multicastLock;
    private final LanMulticast lanMulticast = new LanMulticast(this::allowLanMulticast);
    private final GenesisPower genesisPower = new GenesisPower(new GenesisPower.Sink() {
        @Override public void hold(long timeoutMillis) { holdGenesisWakeLock(timeoutMillis); }
        @Override public void release() { releaseGenesisWakeLock(); }
        @Override public void notice(GenesisPower.Progress progress) { updateForegroundNotice(progress); }
    });
    private final ScheduledExecutorService genesisPoll = Executors.newSingleThreadScheduledExecutor(work -> {
        Thread thread = new Thread(work, "core-genesis-power");
        thread.setDaemon(true);
        return thread;
    });
    private final Object listenerLock = new Object();
    private LocalServerSocket server;
    private volatile boolean stopping;

    private static final class Window {
        final LocalSocket socket;
        final WindowOutput output;

        Window(LocalSocket socket) throws IOException {
            this.socket = socket;
            output = new WindowOutput(socket.getOutputStream(), () -> closeWindow(this), 2L * MAX_ANSWER);
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        startForegroundNotice();
        try {
            connectivity = getSystemService(ConnectivityManager.class);
            if (connectivity != null) connectivity.registerDefaultNetworkCallback(networkReturn);
        } catch (RuntimeException unavailable) {
            connectivity = null;
        }
        copies = new CopyTree(this);
        copies.start();
        startHost();
        genesisPoll.scheduleWithFixedDelay(this::pollGenesisProgress, 0, GenesisPower.POLL_MILLIS, TimeUnit.MILLISECONDS);
        genesisPoll.scheduleWithFixedDelay(this::pollContactPayment, 1, 2, TimeUnit.SECONDS);
        Thread accept = new Thread(() -> HostAttachment.listen(
                () -> stopping, this::listen, SystemClock::sleep), "core-accept");
        accept.setDaemon(true);
        accept.start();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        stopping = true;
        if (connectivity != null) {
            try { connectivity.unregisterNetworkCallback(networkReturn); }
            catch (RuntimeException ignored) {}
        }
        genesisPoll.shutdownNow();
        if (copies != null) copies.stop();
        synchronized (listenerLock) {
            if (server != null) {
                // Wake an accept waiting on the descriptor before closing it.
                try { Os.shutdown(server.getFileDescriptor(), OsConstants.SHUT_RDWR); } catch (ErrnoException ignored) {}
                try { server.close(); } catch (IOException ignored) {}
                server = null;
            }
        }
        Window old;
        synchronized (windowLock) {
            old = client;
            client = null;
        }
        closeWindow(old);
        synchronized (lock) {
            stopHost();
        }
        super.onDestroy();
    }

    private void startForegroundNotice() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (Build.VERSION.SDK_INT >= 26) {
            nm.createNotificationChannel(new NotificationChannel(CHANNEL, "GrinSight", NotificationManager.IMPORTANCE_LOW));
        }
        Notification n = foregroundNotice(null);
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTICE_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTICE_ID, n);
        }
    }

    private Notification.Builder noticeBuilder(String channel) {
        return Build.VERSION.SDK_INT >= 26
                ? new Notification.Builder(this, channel) : new Notification.Builder(this);
    }

    private PendingIntent openWallet() {
        return PendingIntent.getActivity(this, 0, new Intent(this, FlyActivity.class), PendingIntent.FLAG_IMMUTABLE);
    }

    private Notification foregroundNotice(GenesisPower.Progress progress) {
        Notification.Builder b = noticeBuilder(CHANNEL);
        if (progress != null) {
            if (GenesisNotice.hasTarget(progress)) {
                b.setProgress(100, (int) (100.0 * progress.verified / progress.target), false);
            } else if (progress.active) {
                b.setProgress(100, 0, true);
            }
        }
        return b.setContentTitle("GrinSight")
                .setContentText(hostEnded ? GenesisNotice.stopped(noticeLanguage(false))
                        : hostLocked ? GenesisNotice.locked(noticeLanguage(false))
                        : GenesisNotice.text(noticeLanguage(false), progress))
                .setSmallIcon(progress == null ? android.R.drawable.stat_sys_download_done : android.R.drawable.stat_sys_download)
                .setContentIntent(openWallet())
                .setOnlyAlertOnce(true)
                .setOngoing(true)
                .build();
    }

    private String noticeLanguage(boolean optional) {
        java.nio.file.Path settings = new File(getFilesDir(), "ui.txt").toPath();
        try {
            if (Files.size(settings) <= 4096) {
                return PaymentNoticeText.preference(Files.readAllLines(settings, StandardCharsets.UTF_8), optional);
            }
        } catch (java.nio.file.NoSuchFileException defaults) {
            return "en";
        } catch (IOException | SecurityException ignored) {
        }
        return optional ? null : "en";
    }

    private void updateForegroundNotice(GenesisPower.Progress progress) {
        if (!stopping) getSystemService(NotificationManager.class).notify(NOTICE_ID, foregroundNotice(progress));
    }

    private void publishPaymentNotice(PaymentNotices.Notice notice) {
        if (notice == null) return;
        int icon = notice.sent ? android.R.drawable.stat_sys_upload_done : android.R.drawable.stat_notify_more;
        publishPrivateNotice(PAYMENT_CHANNEL, notice.payment.notificationTag, icon,
                PaymentNoticeText::channel, language -> PaymentNoticeText.text(language, notice));
    }

    // Never include the listing or the reply itself in a board notification.
    private void publishBoardNotice() {
        publishPrivateNotice(BOARD_CHANNEL, BOARD_TAG, android.R.drawable.stat_notify_chat,
                PaymentNoticeText::boardChannel, PaymentNoticeText::boardReply);
    }

    // While the window is before the owner, it shows what came by itself.
    private boolean windowInFront() {
        ActivityManager manager = getSystemService(ActivityManager.class);
        List<ActivityManager.RunningAppProcessInfo> processes = manager == null ? null : manager.getRunningAppProcesses();
        if (processes == null) return false;
        for (ActivityManager.RunningAppProcessInfo process : processes) {
            if (getPackageName().equals(process.processName)
                    && process.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND) return true;
        }
        return false;
    }

    private void publishPersonNotice(JSONObject event) {
        PersonNotices.What what = event == null ? null : personNotices.heard(event.optString("kind"), event.optString("id"));
        if (what == null || windowInFront()) return;
        publishPrivateNotice(PERSON_CHANNEL, PERSON_TAG, android.R.drawable.stat_notify_chat,
                PersonNotices::channel, language -> PersonNotices.text(language, what));
    }

    private void publishPrivateNotice(String channelId, String tag, int icon,
            Function<String, String> channelName, Function<String, String> body) {
        if (stopping) return;
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null || !manager.areNotificationsEnabled()) return;
        String language = noticeLanguage(true);
        if (language == null) return;
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationChannel channel = new NotificationChannel(channelId,
                    channelName.apply(language), NotificationManager.IMPORTANCE_DEFAULT);
            channel.setLockscreenVisibility(Notification.VISIBILITY_PRIVATE);
            manager.createNotificationChannel(channel);
        }
        // The lock-screen version must contain no payment or conversation details.
        Notification publicNotice = noticeBuilder(channelId).setContentTitle("GrinSight").setSmallIcon(icon).build();
        String message = body.apply(language);
        Notification.Builder builder = noticeBuilder(channelId)
                .setContentTitle("GrinSight").setContentText(message).setSmallIcon(icon)
                .setContentIntent(openWallet()).setAutoCancel(true)
                .setVisibility(Notification.VISIBILITY_PRIVATE).setPublicVersion(publicNotice);
        if (PAYMENT_CHANNEL.equals(channelId)) {
            builder.setStyle(new Notification.BigTextStyle().bigText(message));
        }
        try {
            manager.notify(tag, 0, builder.build());
        } catch (SecurityException permissionChanged) {
            // Permission can be revoked after areNotificationsEnabled().
        }
    }

    private void pollContactPayment() {
        synchronized (lock) {
            if (stopping || hostIn == null) return;
            PaymentNotices.Query query;
            synchronized (paymentNotices) { query = paymentNotices.next(SystemClock.elapsedRealtime()); }
            if (query == null) return;
            String request = "{\"jsonrpc\":\"2.0\",\"id\":\"" + query.id
                    + "\",\"method\":\"paycore.send.status\",\"params\":{\"op\":\"" + query.payment.op + "\"}}\n";
            try {
                hostIn.write(request.getBytes(StandardCharsets.UTF_8));
                hostIn.flush();
            } catch (IOException stopped) {
                synchronized (paymentNotices) { paymentNotices.stop(); }
            }
        }
    }

    private void observePaymentReply(InputStream source, String id, JSONObject frame) {
        JSONObject status = frame.optJSONObject("result");
        JSONObject error = frame.optJSONObject("error");
        JSONObject broadcasts = status == null ? null : status.optJSONObject("broadcasts");
        String state = status == null ? "" : status.optString("state");
        boolean sent = state.equals("confirmed") || (broadcasts != null && broadcasts.optLong("accepted") > 0);
        boolean terminal = state.equals("cancelled") || state.equals("released") || state.equals("dead")
                || status != null && Boolean.TRUE.equals(status.opt("session_expired"))
                || error != null && (error.optInt("code") == -32012 || error.optInt("code") == -32040);
        boolean manual = status != null && Boolean.TRUE.equals(status.opt("reply_needs_signature"));
        PaymentNotices.Notice notice;
        synchronized (windowLock) {
            if (activeOutput != source) return;
            synchronized (paymentNotices) {
                notice = paymentNotices.observed(id, SystemClock.elapsedRealtime(), sent, terminal, manual);
            }
        }
        publishPaymentNotice(notice);
    }

    private void observeWalletEvent(InputStream source, JSONObject frame) {
        if (!"paycore.event".equals(frame.opt("method"))) return;
        JSONObject params = frame.optJSONObject("params");
        if (params != null && "board".equals(params.opt("source"))) {
            synchronized (windowLock) {
                if (activeOutput != source) return;
            }
            publishBoardNotice();
            return;
        }
        if (params != null && "events".equals(params.opt("source"))) {
            synchronized (windowLock) {
                if (activeOutput != source) return;
            }
            publishPersonNotice(params.optJSONObject("event"));
            return;
        }
        if (params == null || !"broadcast".equals(params.opt("source"))) return;
        JSONObject event = params.optJSONObject("event");
        if (event == null || !"accepted".equals(event.opt("outcome"))) return;
        PaymentNotices.Notice notice;
        synchronized (windowLock) {
            if (activeOutput != source) return;
            synchronized (paymentNotices) { notice = paymentNotices.accepted(event.optString("op")); }
        }
        publishPaymentNotice(notice);
    }

    private boolean trackPayment(String line, Window window) {
        if (line.length() > 1024 || !line.contains("\"service.track_payment\"")) return false;
        JSONObject request;
        try {
            request = new JSONObject(line);
        } catch (JSONException invalid) {
            return false;
        }
        if (!"service.track_payment".equals(request.opt("method"))) return false;
        Object id = request.opt("id");
        if (!(id instanceof Integer || id instanceof Long)) return true;
        JSONObject payment = request.optJSONObject("params");
        boolean tracked = false;
        synchronized (lock) {
            synchronized (windowLock) { if (client != window) return true; }
            if (payment != null && hostIn != null && !stopping) {
                synchronized (paymentNotices) {
                    tracked = paymentNotices.track(payment.optString("op"));
                }
            }
        }
        String answer = "{\"jsonrpc\":\"2.0\",\"id\":" + id + ",\"result\":{\"tracked\":" + tracked + "}}";
        writeWindow(window, null, WindowOutput.Kind.ANSWER, answer.getBytes(StandardCharsets.UTF_8));
        return true;
    }

    // The Android timeout also covers a stuck host or JVM, independently of cleanup.
    private void holdGenesisWakeLock(long timeoutMillis) {
        if (stopping) return;
        if (genesisWakeLock == null) {
            PowerManager power = getSystemService(PowerManager.class);
            if (power == null) return;
            genesisWakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "GrinSight:genesis");
            genesisWakeLock.setReferenceCounted(false);
        }
        genesisWakeLock.acquire(timeoutMillis);
    }

    private void releaseGenesisWakeLock() {
        if (genesisWakeLock != null && genesisWakeLock.isHeld()) genesisWakeLock.release();
    }

    private void allowLanMulticast(boolean listening) {
        try {
            if (listening) {
                if (multicastLock == null) {
                    WifiManager wifi = getApplicationContext().getSystemService(WifiManager.class);
                    if (wifi == null) return;
                    multicastLock = wifi.createMulticastLock("GrinSight:nearby");
                    multicastLock.setReferenceCounted(false);
                }
                if (!multicastLock.isHeld()) multicastLock.acquire();
            } else if (multicastLock != null && multicastLock.isHeld()) {
                multicastLock.release();
            }
        } catch (SecurityException unavailable) {
            // A device policy can withhold multicast. Other transports stay usable.
        }
    }

    private void pollGenesisProgress() {
        synchronized (lock) {
            if (stopping || hostIn == null) return;
            String lanId = lanMulticast.query(UUID.randomUUID().toString());
            String lanQuery = "{\"jsonrpc\":\"2.0\",\"id\":\"" + lanId
                    + "\",\"method\":\"host.glaux.discovery_active\",\"params\":{}}\n";
            try {
                hostIn.write(lanQuery.getBytes(StandardCharsets.UTF_8));
                hostIn.flush();
            } catch (IOException stopped) {
                lanMulticast.stop();
                return;
            }
            String id;
            synchronized (genesisPower) { id = genesisPower.request(SystemClock.elapsedRealtime()); }
            if (id == null) return;
            String request = "{\"jsonrpc\":\"2.0\",\"id\":\"" + id
                    + "\",\"method\":\"paycore.chain.checkpoint_control\",\"params\":{\"request\":{\"action\":\"status\"}}}\n";
            try {
                hostIn.write(request.getBytes(StandardCharsets.UTF_8));
                hostIn.flush();
            } catch (IOException stopped) {
                synchronized (genesisPower) { genesisPower.stop(); }
            }
        }
    }

    private static GenesisPower.Progress genesisProgress(byte[] frame) {
        try {
            JSONObject result = new JSONObject(new String(frame, StandardCharsets.UTF_8)).optJSONObject("result");
            if (result == null) return null;
            JSONObject progress = result.optJSONObject("genesis_progress");
            if (progress == null) return null;
            String stage = progress.optString("stage");
            long verified = progress.optLong("verified", -1);
            if ((!stage.equals("checking") && !stage.equals("migrating")) || verified < 0) return null;
            return new GenesisPower.Progress(stage, Boolean.TRUE.equals(result.opt("bootstrap_power_active")),
                    verified, progress.optLong("target", -1));
        } catch (JSONException invalid) {
            return null;
        }
    }

    private static boolean saysLocked(byte[] frame) {
        try {
            JSONObject error = new JSONObject(new String(frame, StandardCharsets.UTF_8)).optJSONObject("error");
            return error != null && error.optInt("code") == -32040;
        } catch (JSONException invalid) {
            return false;
        }
    }

    private void genesisReceipt(InputStream out, String id, byte[] frame) {
        synchronized (windowLock) { if (activeOutput != out) return; }
        // Let the host's output drain while stopHost is closing it. A stop
        // invalidates its pending id before another host can take its place.
        synchronized (genesisPower) {
            if (genesisPower.accepts(id, SystemClock.elapsedRealtime())) {
                boolean locked = saysLocked(frame);
                boolean changed = locked != hostLocked;
                hostLocked = locked;
                genesisPower.observed(genesisProgress(frame));
                if (changed) updateForegroundNotice(genesisProgress(frame));
            }
        }
    }

    private List<String> hostArgs() {
        String lib = getApplicationInfo().nativeLibraryDir;
        String files = getFilesDir().getAbsolutePath();
        List<String> a = new ArrayList<>();
        a.add(lib + "/libfly_paycore_host.so");
        // several wallets side by side: the window writes down which one opens
        a.add("--profile"); a.add(files + "/" + WalletChoice.folder(new File(files, WalletChoice.FILE)));
        a.add("--guard-dir"); a.add(files + "/guard");
        // the first line of its input is the device's key for the guard
        a.add("--device-key-stdin");
        // the window's choices (ui.txt next to the profile): the two parts the
        // owner can switch off - Tor and Nostr
        boolean torOff = false, nostrOff = false;
        try {
            for (String line : Files.readAllLines(new File(files, "ui.txt").toPath(), StandardCharsets.UTF_8)) {
                String word = line.trim();
                if (word.equals("tor=off")) torOff = true;
                if (word.equals("nostr=off")) nostrOff = true;
            }
        } catch (IOException ignored) {
        }
        a.add("--chain"); a.add(lib + "/libfly_chain.so");
        // with Tor off the programs that need it stay named: the wallet process
        // holds them back until the switch is turned (K193). Keep the Nostr
        // helper available so live reconfiguration can start it when enabled.
        a.add("--onion"); a.add(lib + "/libfly_onion.so");
        a.add("--transport"); a.add(lib + "/libfly_mailbox.so");
        a.add("--relay"); a.add("wss://relay.floonet.dev");
        if (nostrOff) a.add("--nostr-off");
        // the user's choice of Tor bridges: a file next to the profile, written by the window
        a.add("--tor-bridges"); a.add(files + "/tor-bridges.txt");
        if (torOff) a.add("--chain-no-tor");
        return a;
    }

    private volatile boolean hostEnded;
    // the process is there, but its wallet is not open: nothing is received
    private volatile boolean hostLocked;

    private void startHost() {
        synchronized (lock) {
            try {
                ProcessBuilder pb = new ProcessBuilder(hostArgs());
                pb.directory(getFilesDir());
                pb.redirectError(ProcessBuilder.Redirect.to(new File("/dev/null")));
                host = pb.start();
                if (hostEnded) {
                    hostEnded = false;
                    hostLocked = false;
                    updateForegroundNotice(null);
                }
                hostIn = host.getOutputStream();
                giveDeviceKey(hostIn);
                final InputStream out = host.getInputStream();
                synchronized (windowLock) { activeOutput = out; }
                Thread t = new Thread(() -> pumpHostOut(out), "core-host-out");
                t.setDaemon(true);
                t.start();
            } catch (IOException e) {
                // started but not told its first line: it is of no use
                if (host != null) host.destroy();
                host = null;
                hostIn = null;
            }
        }
    }

    /**
     * The one line the wallet process expects before any request: the key
     * the Keystore keeps for the rollback guard, or an empty key when the
     * Keystore cannot be used (the Android host refuses to unlock until
     * the key is available). Called under lock, before
     * any window's line can be written.
     */
    private void giveDeviceKey(OutputStream to) throws IOException {
        byte[] key = DeviceKey.load(getFilesDir());
        byte[] line = DeviceKeyFile.line(key);
        try {
            to.write(line);
            to.flush();
        } finally {
            java.util.Arrays.fill(line, (byte) 0);
            if (key != null) java.util.Arrays.fill(key, (byte) 0);
        }
    }

    private void stopHost() {
        lanMulticast.stop();
        synchronized (genesisPower) { genesisPower.stop(); }
        synchronized (paymentNotices) { paymentNotices.stop(); }
        if (host == null) return;
        synchronized (windowLock) { activeOutput = null; }
        try {
            // end of input: the host locks the profile and exits
            hostIn.close();
        } catch (IOException ignored) {
        }
        try {
            if (!host.waitFor(5, java.util.concurrent.TimeUnit.SECONDS)) host.destroy();
        } catch (InterruptedException e) {
            host.destroy();
        }
        host = null;
        hostIn = null;
    }

    // Inspect the top-level receipt id. Normal replies and notifications are
    // forwarded as their original bytes.
    private static String stringId(InputStream frame) {
        try (JsonReader reader = new JsonReader(new InputStreamReader(frame, StandardCharsets.UTF_8))) {
            reader.beginObject();
            while (reader.hasNext()) {
                if (reader.nextName().equals("id")) {
                    return reader.peek() == JsonToken.STRING ? reader.nextString() : null;
                }
                reader.skipValue();
            }
        } catch (IOException | IllegalStateException ignored) {
        }
        return null;
    }

    // Called under lock, after selecting a window and before its first call.
    private void writeFence(String marker) throws IOException {
        if (hostIn == null) throw new IOException("core unavailable");
        String request = "{\"jsonrpc\":\"2.0\",\"method\":\"host.window.suspend\",\"id\":\"" + marker + "\"}\n";
        hostIn.write(request.getBytes(StandardCharsets.UTF_8));
        hostIn.flush();
    }

    private void pumpHostOut(InputStream out) {
        try (InputStream in = new BufferedInputStream(out, 65536);
             HostFrame line = new HostFrame(MAX_LINE, MAX_ANSWER)) {
            while (true) {
                int length = HostFrame.readLine(in, line, MAX_ANSWER);
                if (length < 0) return;
                if (length > MAX_ANSWER) continue;
                boolean walletEvent = length <= 4096 && line.isWalletEvent();
                String id = walletEvent ? null : stringId(line.readBuffer());
                if (id != null && id.startsWith(LanMulticast.PREFIX)) {
                    boolean listening = false;
                    if (length <= 512) {
                        try { listening = Boolean.TRUE.equals(new JSONObject(line.toString("UTF-8")).opt("result")); }
                        catch (JSONException invalid) { /* Unconfirmed status releases the lock. */ }
                    }
                    synchronized (lock) {
                        if (activeOutput == out) lanMulticast.answer(id, listening);
                    }
                    continue;
                }
                if (id != null && id.startsWith(GenesisPower.RECEIPT_PREFIX)) {
                    genesisReceipt(out, id, line.toByteArray());
                    continue;
                }
                boolean paymentReceipt = id != null && id.startsWith(PaymentNotices.RECEIPT_PREFIX);
                // Board replies arrive as id-less events whether or not a payment is waiting.
                if (length <= 4096 && (paymentReceipt || walletEvent)) {
                    try {
                        JSONObject frame = new JSONObject(line.toString(StandardCharsets.UTF_8.name()));
                        if (paymentReceipt) observePaymentReply(out, id, frame);
                        else observeWalletEvent(out, frame);
                    } catch (JSONException invalid) {
                        // The wallet window still receives the original bytes.
                    }
                }
                if (paymentReceipt) continue;
                Window target;
                String restartId = null;
                synchronized (windowLock) {
                    if (activeOutput != out || client == null) continue;
                    if (fence.waiting() && !fence.deliver(id)) {
                        restartId = fence.takeRestartReceipt();
                        if (restartId == null) continue;
                    }
                    target = client;
                }
                if (restartId != null) {
                    replyToRestart(restartId, target, out, readyAfterRestart(line));
                } else {
                    WindowOutput.Kind kind = !walletEvent ? WindowOutput.Kind.ANSWER
                            : line.isChainEvent() ? WindowOutput.Kind.CHAIN_EVENT : WindowOutput.Kind.EVENT;
                    writeWindow(target, out, kind, line.toByteArray());
                }
            }
        } catch (IOException ignored) {
        } finally {
            hostOutputEnded(out);
        }
    }

    private void hostOutputEnded(InputStream out) {
        synchronized (lock) {
            Window old;
            synchronized (windowLock) {
                // A replaced child must never disconnect a newly attached window.
                if (activeOutput != out) return;
                activeOutput = null;
                old = client;
                client = null;
            }
            closeWindow(old);
            stopHost();
            // nothing is received until the wallet is opened: the notice must not say it runs
            hostEnded = true;
            updateForegroundNotice(null);
        }
    }

    private void writeWindow(Window window, InputStream fromHost, WindowOutput.Kind kind, byte[] line) {
        window.output.write(line, kind, () -> {
            synchronized (windowLock) {
                return client == window && (fromHost == null || activeOutput == fromHost);
            }
        });
    }

    private void detachWindow(Window window) {
        synchronized (windowLock) {
            if (client == window) client = null;
        }
        closeWindow(window);
    }

    private static void closeWindow(Window window) {
        if (window == null) return;
        window.output.close();
        // Interrupt a reader or writer without waiting on its I/O lock.
        try { window.socket.shutdownInput(); } catch (IOException ignored) {}
        try { window.socket.shutdownOutput(); } catch (IOException ignored) {}
        try { window.socket.close(); } catch (IOException ignored) {}
    }

    private void listen() throws IOException {
        LocalServerSocket listener;
        synchronized (listenerLock) {
            if (stopping) return;
            server = listener = new LocalServerSocket(getPackageName() + ".core");
        }
        try {
            acceptLoop(listener);
        } finally {
            synchronized (listenerLock) {
                if (server == listener) {
                    server = null;
                    listener.close();
                }
            }
        }
    }

    private void acceptLoop(LocalServerSocket listener) throws IOException {
        while (!stopping) {
            LocalSocket s = listener.accept();
            try {
                // only this app's own processes
                if (s.getPeerCredentials().getUid() != Process.myUid()) {
                    s.close();
                    continue;
                }
                serve(s);
            } catch (IOException e) {
                try {
                    s.close();
                } catch (IOException ignored) {
                }
            }
        }
    }

    /** One window at a time; a new one takes the place of the old, whose socket is closed. */
    private void serve(LocalSocket s) throws IOException {
        Window window = new Window(s);
        synchronized (lock) {
            if (stopping) {
                // its writer thread already waits
                closeWindow(window);
                throw new IOException("service stopping");
            }
            Window old;
            String marker = "window-" + UUID.randomUUID();
            synchronized (windowLock) {
                if (stopping) {
                    closeWindow(window);
                    throw new IOException("service stopping");
                }
                fence.replace(marker);
                old = client;
                client = window;
            }
            closeWindow(old);
            try {
                HostAttachment.attach(host != null && host.isAlive() && hostIn != null,
                    () -> { stopHost(); startHost(); }, () -> writeFence(marker));
            } catch (IOException e) {
                detachWindow(window);
                throw e;
            }
        }
        Thread t = new Thread(() -> {
            WindowRequest line = new WindowRequest();
            try (InputStream in = new BufferedInputStream(s.getInputStream(), 65536)) {
                while (true) {
                    // a line longer than MAX_LINE is skipped, never held whole
                    int got = HostFrame.readLine(in, line, MAX_LINE);
                    if (got < 0) break;
                    if (got > MAX_LINE) continue;
                    try {
                        WindowRequest.Control control = line.control();
                        if (control == WindowRequest.Control.RESTART && got <= 1024) {
                            restart(line.toString(StandardCharsets.UTF_8.name()), window);
                            continue;
                        }
                        if (control == WindowRequest.Control.TRACK && got <= 1024
                                && trackPayment(line.toString(StandardCharsets.UTF_8.name()), window)) continue;
                        synchronized (lock) {
                            synchronized (windowLock) { if (client != window) break; }
                            if (hostIn == null) break;
                            line.write('\n');
                            line.writeTo(hostIn);
                            hostIn.flush();
                        }
                    } finally {
                        line.reset();
                    }
                }
            } catch (IOException ignored) {
            } finally {
                line.reset();
                detachWindow(window);
            }
        }, "core-window-in");
        t.setDaemon(true);
        t.start();
    }

    /** The window changed how the host is started: start it again, answer the request. */
    private void restart(String line, Window window) {
        String id = "null";
        int at = line.indexOf("\"id\":");
        if (at >= 0) {
            int end = at + 5;
            while (end < line.length() && (Character.isDigit(line.charAt(end)))) end++;
            if (end > at + 5) id = line.substring(at + 5, end);
        }
        synchronized (lock) {
            String marker = "window-" + UUID.randomUUID();
            synchronized (windowLock) {
                if (client != window) return;
                fence.replaceForRestart(marker, id);
            }
            stopHost();
            startHost();
            try {
                if (host == null || !host.isAlive()) throw new IOException("core unavailable");
                writeFence(marker);
                return;
            } catch (IOException e) {
                synchronized (windowLock) { fence.replace(marker); }
            }
        }
        replyToRestart(id, window, null, false);
    }

    private static boolean readyAfterRestart(HostFrame line) {
        try {
            JSONObject reply = new JSONObject(line.toString(StandardCharsets.UTF_8.name()));
            JSONObject status = reply.optJSONObject("result");
            if (!"2.0".equals(reply.optString("jsonrpc")) || status == null || status.optInt("api_version") <= 0) {
                return false;
            }
            String profile = status.optString("profile");
            return "locked".equals(profile) || "none".equals(profile);
        } catch (IOException | JSONException invalidReply) {
            return false;
        }
    }

    private void replyToRestart(String id, Window window, InputStream source, boolean up) {
        String answer = up
                ? "{\"jsonrpc\":\"2.0\",\"id\":" + id + ",\"result\":{}}"
                : "{\"jsonrpc\":\"2.0\",\"id\":" + id + ",\"error\":{\"code\":-32049,\"message\":\"profile_io\",\"data\":{\"kind\":\"profile_io\",\"reason\":\"the wallet process did not start\"}}}";
        writeWindow(window, source, WindowOutput.Kind.ANSWER, answer.getBytes(StandardCharsets.UTF_8));
    }
}
