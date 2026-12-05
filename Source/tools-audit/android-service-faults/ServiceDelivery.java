package org.grinsight.qa;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Bundle;
import android.os.SystemClock;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;
import org.json.JSONArray;

/** Installed only in an isolated instrumentation APK. Drives the service as an ordinary same-uid window. */
public final class ServiceDelivery extends Instrumentation {
    private Bundle arguments;
    private int sequence;
    private LocalSocket socket;
    private BufferedReader input;
    private OutputStream output;
    private volatile boolean trackReturn;
    private final CountDownLatch opened = new CountDownLatch(1);
    private final CountDownLatch background = new CountDownLatch(1);
    private final CountDownLatch resumed = new CountDownLatch(1);

    @Override public void callActivityOnPause(Activity activity) {
        super.callActivityOnPause(activity);
        if (trackReturn && activity instanceof org.grinsight.fly.FlyActivity) background.countDown();
    }

    @Override public void callActivityOnResume(Activity activity) {
        super.callActivityOnResume(activity);
        if (activity instanceof org.grinsight.fly.FlyActivity) opened.countDown();
        if (trackReturn && background.getCount() == 0 && activity instanceof org.grinsight.fly.FlyActivity) {
            resumed.countDown();
        }
    }

    @Override public void onCreate(Bundle arguments) { super.onCreate(arguments); this.arguments=arguments; start(); }

    private void attach() throws Exception {
        closeSocket();
        long deadline=SystemClock.elapsedRealtime()+15000;
        while (true) {
            socket = new LocalSocket();
            try {
                socket.connect(new LocalSocketAddress("org.grinsight.fly.core",LocalSocketAddress.Namespace.ABSTRACT));
                break;
            } catch (IOException error) {
                closeSocket();
                if (SystemClock.elapsedRealtime()>=deadline) throw error;
                SystemClock.sleep(200);
            }
        }
        socket.setSoTimeout(30000);
        input=new BufferedReader(new InputStreamReader(socket.getInputStream(),StandardCharsets.UTF_8));
        output=socket.getOutputStream();
    }

    private void closeSocket() {
        if (socket != null) try { socket.close(); } catch (IOException ignored) {}
        socket=null;
    }

    private JSONObject call(String method, JSONObject params) throws Exception {
        int id=++sequence;
        JSONObject req=new JSONObject().put("jsonrpc","2.0").put("id",id).put("method",method).put("params",params);
        output.write((req.toString()+"\n").getBytes(StandardCharsets.UTF_8)); output.flush();
        String line;
        while ((line=input.readLine())!=null) {
            JSONObject reply=new JSONObject(line);
            if(reply.optInt("id",-1)!=id) continue;
            if(reply.has("error")) throw new IOException(method+" code "+reply.getJSONObject("error").optInt("code"));
            return reply.getJSONObject("result");
        }
        throw new IOException(method+" closed");
    }

    private void stage(String label,String value) {
        Bundle b=new Bundle(); b.putString(label,value); sendStatus(1,b);
    }

    /** Observe Android's own lock table for this package's UID. */
    private void awaitMulticast(boolean expected) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + 40000;
        String entry = "Multicaster{GrinSight:nearby uid=" + android.os.Process.myUid() + "}";
        do {
            boolean held = false;
            try (BufferedReader state = new BufferedReader(new InputStreamReader(
                    new android.os.ParcelFileDescriptor.AutoCloseInputStream(
                            getUiAutomation().executeShellCommand("dumpsys wifi")), StandardCharsets.UTF_8))) {
                for (String line; (line = state.readLine()) != null;) {
                    if (line.trim().equals(entry)) held = true;
                }
            }
            if (held == expected) return;
            SystemClock.sleep(1000);
        } while (SystemClock.elapsedRealtime() < deadline);
        throw new IOException("unexpected Android multicast lock state");
    }

    @Override public void onStart() {
        Bundle end=new Bundle();
        String step="opening";
        try (TestRelayBridge bridge = new TestRelayBridge(Integer.parseInt(arguments.getString("port")))) {
            Context app=getTargetContext();
            if (!app.getPackageName().equals("org.grinsight.fly.serviceqa")) throw new IOException("unexpected package");
            Intent open=new Intent().setComponent(new ComponentName(app,"org.grinsight.fly.FlyActivity"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            app.startActivity(new Intent(app,SetupActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            attach();
            step="creating fixture";
            String password=UUID.randomUUID().toString();
            call("host.profile.create",new JSONObject().put("network","test").put("password",password));
            call("host.unlock",new JSONObject().put("password",password));
            call("host.connection",new JSONObject().put("action","direct").put("consent",true));
            String identity=call("paycore.identity.create",new JSONObject()).getString("public");
            String address=call("paycore.address",new JSONObject()).getString("address");
            String peer=arguments.getString("peer"), dest=arguments.getString("address");
            call("paycore.contacts.add",new JSONObject().put("key",peer).put("address",dest).put("name","Fixture recipient"));
            step="waiting for mailbox";
            long limit=SystemClock.elapsedRealtime()+90000;
            while (!call("host.status",new JSONObject()).getJSONObject("transport").optString("phase").equals("ready")) {
                if(SystemClock.elapsedRealtime()>limit) throw new IOException("transport timeout");
                SystemClock.sleep(250);
            }
            step="checking LAN discovery";
            call("host.glaux.stun",new JSONObject().put("servers","127.0.0.1:9"));
            call("host.glaux.configure",new JSONObject().put("enabled",true).put("listen","").put("advertise",""));
            awaitMulticast(true);
            call("host.glaux.configure",new JSONObject().put("enabled",false).put("listen","").put("advertise",""));
            awaitMulticast(false);
            stage("multicast", "acquired during LAN discovery and released after disabling it");
            stage("synthetic_contact",identity+" "+address);
            step="sending";
            JSONObject pending=call("paycore.messages.send",new JSONObject().put("key",peer).put("text","Service receipt fixture"));
            String id=pending.getString("id");
            if(!pending.getString("state").equals("waiting")) throw new IOException("not waiting");
            closeSocket();
            trackReturn=true;
            app.startActivity(open);
            if (!opened.await(30, TimeUnit.SECONDS)) throw new IOException("wallet window never opened");
            stage("client_detached",id);
            // No RPCs or Activity resumption during retries. The parent waits for delivery on its own relay.
            if (!background.await(60, TimeUnit.SECONDS) || !resumed.await(120, TimeUnit.SECONDS)) {
                throw new IOException("missing wallet Activity pause or resume");
            }
            step="checking journal";
            attach();
            JSONArray messages=call("paycore.messages.list",new JSONObject().put("key",peer)).getJSONArray("messages");
            if(messages.length()!=1) throw new IOException("outgoing row count "+messages.length());
            JSONObject row=messages.getJSONObject(0);
            if(!id.equals(row.optString("id"))||!"out".equals(row.optString("dir"))||
                !"relay_accepted".equals(row.optString("state"))) throw new IOException("receipt missing");
            end.putString("service_delivery","one acknowledged outgoing row on "+bridge.addresses());
            finish(Activity.RESULT_OK,end);
        } catch(Throwable error) {
            end.putString("fixture_error",step+" "+error.getClass().getSimpleName()+" "+error.getMessage());
            finish(Activity.RESULT_CANCELED,end);
        } finally { closeSocket(); }
    }
}
