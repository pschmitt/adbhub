package dev.pschmitt.adbhub.helper;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.RemoteInput;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.ContentObserver;
import android.net.ConnectivityManager;
import android.net.Network;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.security.SecureRandom;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Keeps this phone connected to the hub it joined: a control WebSocket, on which the hub asks for
 * data connections, each relayed to the phone's own adbd (or its pairing service). The bytes are
 * adb's; the hub's adb does the authentication. Protocol: src/web/join.rs.
 */
public final class RelayService extends Service {
  private static final String TAG = "adbhub";
  private static final String CHANNEL = "hub";
  private static final String CHANNEL_PAIR = "pair";
  private static final int NOTE = 1;
  private static final int NOTE_PAIR = 2;
  private static final String ACTION_PAIR = "pair";
  private static final String ACTION_CODE = "code";
  private static final String KEY_CODE = "code";
  private static final long BACKOFF_MIN_MS = 2000;
  private static final long BACKOFF_MAX_MS = 5 * 60000;
  private static final long PAIR_WAIT_MS = 5 * 60000;

  enum Link {
    OFF,
    CONNECTING,
    CONNECTED
  }

  // What the status screen shows.
  static volatile Link link = Link.OFF;
  /** The hub's adb: "device", "unauthorized", "offline"; "none" when adbd does not listen. */
  static volatile String adb = "";
  /** What pairing is doing, or why it failed; null: nothing. */
  static volatile String pairing;
  static volatile boolean pairingBusy;
  static volatile String error;

  private final ExecutorService pool = Executors.newCachedThreadPool();
  private final Set<Runnable> relays = ConcurrentHashMap.newKeySet();
  private final Object wake = new Object();
  /** Set by {@link #wakeUp}: connect again without waiting. Guarded by {@link #wake}. */
  private boolean hurry;
  private final AtomicBoolean probing = new AtomicBoolean();
  private volatile boolean probeAgain;
  private volatile boolean stopped;
  private volatile WebSocket control;
  private volatile int adbPort;
  private volatile int pairPort;
  private Network network;
  private Thread worker;
  private ConnectivityManager.NetworkCallback networks;
  private ContentObserver wirelessDebugging;

  /** Starts the service when this phone has joined a hub. */
  static void start(Context ctx) {
    if (Hub.load(ctx) == null) return;
    try {
      ctx.startForegroundService(new Intent(ctx, RelayService.class));
    } catch (RuntimeException e) {
      // Not allowed from the background right now; the app or a reboot starts it.
      Log.w(TAG, "cannot start the hub connection", e);
    }
  }

  /** Pairs with the hub: by itself through Shizuku, else with the code the user types. */
  static void pair(Context ctx) {
    ctx.startForegroundService(new Intent(ctx, RelayService.class).setAction(ACTION_PAIR));
  }

  @Override
  public IBinder onBind(Intent intent) {
    return null;
  }

  @Override
  public void onCreate() {
    super.onCreate();
    NotificationManager nm = getSystemService(NotificationManager.class);
    nm.createNotificationChannel(
        new NotificationChannel(CHANNEL, "Hub connection", NotificationManager.IMPORTANCE_MIN));
    nm.createNotificationChannel(
        new NotificationChannel(CHANNEL_PAIR, "Pairing code", NotificationManager.IMPORTANCE_HIGH));
    startForeground(NOTE, note("Connecting"));

    networks =
        new ConnectivityManager.NetworkCallback() {
          @Override
          public void onAvailable(Network n) {
            boolean moved = network != null && !network.equals(n);
            network = n;
            // The old connection is on a network that is gone: do not wait for it to time out.
            if (moved) drop();
            wakeUp();
            probe();
          }
        };
    getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(networks);
    wirelessDebugging =
        new ContentObserver(new Handler(Looper.getMainLooper())) {
          @Override
          public void onChange(boolean self) {
            probe();
          }
        };
    getContentResolver()
        .registerContentObserver(Settings.Global.getUriFor("adb_wifi_enabled"), false, wirelessDebugging);
    worker = new Thread(this::run, "hub");
    worker.start();
  }

  @Override
  public int onStartCommand(Intent intent, int flags, int startId) {
    // Every startForegroundService() call wants this, also when it runs already.
    startForeground(NOTE, note(status()));
    if (Hub.load(this) == null) {
      stopSelf();
      return START_NOT_STICKY;
    }
    String action = intent == null ? null : intent.getAction();
    if (ACTION_PAIR.equals(action)) {
      startPairing();
    } else if (ACTION_CODE.equals(action)) {
      Bundle reply = RemoteInput.getResultsFromIntent(intent);
      CharSequence code = reply == null ? null : reply.getCharSequence(KEY_CODE);
      if (code != null) sendCode(code.toString().replaceAll("\\D", ""));
    }
    wakeUp();
    return START_STICKY;
  }

  @Override
  public void onDestroy() {
    stopped = true;
    getSystemService(ConnectivityManager.class).unregisterNetworkCallback(networks);
    getContentResolver().unregisterContentObserver(wirelessDebugging);
    getSystemService(NotificationManager.class).cancel(NOTE_PAIR);
    worker.interrupt();
    drop();
    pool.shutdownNow();
    link = Link.OFF;
    adb = "";
    pairing = null;
    pairingBusy = false;
    super.onDestroy();
  }

  // --- control connection ----------------------------------------------------------------

  private void run() {
    long backoff = BACKOFF_MIN_MS;
    while (!stopped) {
      Hub hub = Hub.load(this);
      if (hub == null) break;
      synchronized (wake) {
        hurry = false;
      }
      set(Link.CONNECTING);
      long started = System.nanoTime();
      try (WebSocket ws = new WebSocket(hub.url, "/api/join/control", hub.token)) {
        control = ws;
        error = null;
        set(Link.CONNECTED);
        adbPort = 0;
        probe();
        for (byte[] msg = ws.read(); msg != null; msg = ws.read()) {
          if (ws.kind == WebSocket.TEXT) handle(hub, new String(msg, java.nio.charset.StandardCharsets.UTF_8));
        }
      } catch (WebSocket.Refused e) {
        if (e.status == 401) {
          // Removed on the hub: the credential is worthless now.
          Hub.forget(this);
          error = "The hub removed this phone";
          break;
        }
        error = e.getMessage();
      } catch (IOException | RuntimeException e) {
        // Closed by this service itself when it stops.
        if (!stopped) error = e.getMessage();
      }
      control = null;
      closeRelays();
      adb = "";
      if (stopped) break;
      set(Link.CONNECTING);
      if (System.nanoTime() - started > 60000L * 1000000L) backoff = BACKOFF_MIN_MS;
      synchronized (wake) {
        try {
          if (!hurry) wake.wait(backoff);
        } catch (InterruptedException e) {
          break;
        }
        if (hurry) backoff = BACKOFF_MIN_MS / 2;
      }
      backoff = Math.min(backoff * 2, BACKOFF_MAX_MS);
    }
    link = Link.OFF;
    if (!stopped) stopSelf();
  }

  private void handle(Hub hub, String line) {
    String[] part = line.split(" ", 2);
    String arg = part.length > 1 ? part[1] : "";
    switch (part[0]) {
      case "OPEN":
        String[] open = arg.split(" ");
        if (open.length == 2 && open[0].matches("[0-9a-f]+")) {
          pool.execute(() -> relay(hub, open[0], open[1].equals("pair") ? pairPort : adbPort));
        }
        break;
      case "ADB":
        adb = arg;
        if (arg.equals("device")) pairing = null;
        break;
      case "PAIRED":
        donePairing(null);
        adbPort = 0;
        probe();
        break;
      case "PAIR_FAILED":
        donePairing("Pairing failed: " + arg);
        break;
      default:
        break;
    }
    getSystemService(NotificationManager.class).notify(NOTE, note(status()));
  }

  private boolean tell(String line) {
    WebSocket ws = control;
    if (ws == null) return false;
    try {
      ws.sendText(line);
      return true;
    } catch (IOException e) {
      ws.close();
      return false;
    }
  }

  private void drop() {
    WebSocket ws = control;
    // Closing a TLS socket can block; callers are on the main thread.
    if (ws != null) new Thread(ws::close, "hub-close").start();
  }

  private void wakeUp() {
    synchronized (wake) {
      hurry = true;
      wake.notifyAll();
    }
  }

  // --- adbd ------------------------------------------------------------------------------

  /** Looks for adbd's port and tells the hub when it is a new one. */
  private void probe() {
    probeAgain = true;
    if (stopped || control == null || !probing.compareAndSet(false, true)) return;
    pool.execute(
        () -> {
          try {
            while (probeAgain && !stopped) {
              probeAgain = false;
              int port = AdbPorts.adbd(this, 4000);
              if (port == 0) {
                adb = "none";
                adbPort = 0;
              } else if (port != adbPort) {
                adbPort = port;
                tell("READY");
              }
            }
          } catch (InterruptedException ignored) {
          } finally {
            probing.set(false);
          }
        });
  }

  private void relay(Hub hub, String id, int port) {
    try (Socket local = new Socket()) {
      local.connect(new InetSocketAddress("127.0.0.1", port), 3000);
      local.setTcpNoDelay(true);
      try (WebSocket ws = new WebSocket(hub.url, "/api/join/data/" + id, hub.token)) {
        Runnable close =
            () -> {
              ws.close();
              try {
                local.close();
              } catch (IOException ignored) {
              }
            };
        relays.add(close);
        try {
          pool.execute(
              () -> {
                try {
                  InputStream in = local.getInputStream();
                  byte[] buf = new byte[64 * 1024];
                  for (int n = in.read(buf); n > 0; n = in.read(buf)) ws.sendBinary(buf, n);
                } catch (IOException ignored) {
                }
                close.run();
              });
          OutputStream out = local.getOutputStream();
          for (byte[] msg = ws.read(); msg != null; msg = ws.read()) out.write(msg);
        } finally {
          relays.remove(close);
          close.run();
        }
      }
    } catch (IOException | RuntimeException e) {
      Log.d(TAG, "relay ended: " + e.getMessage());
      if (!AdbPorts.open(port) && port == adbPort) {
        adbPort = 0;
        probe();
      }
    }
  }

  private void closeRelays() {
    for (Runnable close : relays) close.run();
  }

  // --- pairing ---------------------------------------------------------------------------

  private void startPairing() {
    if (pairingBusy) return;
    pairingBusy = true;
    if (Shell.state(this) == Shell.State.READY) {
      pairing = "Pairing through Shizuku";
      String name = "adbhub-" + random(6);
      String secret = random(12);
      // Wireless debugging on, then what "Pair device with QR code" does after a scan.
      Shell.run(
          this,
          (exit, out) ->
              pool.execute(
                  () -> {
                    if (exit == 0) await(name, secret, 20000);
                    else donePairing("Shizuku could not start pairing: " + (out == null ? "" : out.trim()));
                  }),
          "sh",
          "-c",
          "settings put global adb_wifi_enabled 1; for i in 1 2 3 4 5 6 7 8 9 10;"
              + " do [ \"$(settings get global adb_wifi_enabled)\" = 1 ] &&"
              + " [ -n \"$(getprop service.adb.tls.port | tr -d 0)\" ] && break; sleep 1; done;"
              + " service call adb 9 s16 \"$1\" s16 \"$2\"",
          "sh",
          name,
          secret);
    } else {
      pairing = "Open \"Pair device with pairing code\" in Wireless debugging";
      pool.execute(() -> await(null, null, PAIR_WAIT_MS));
    }
  }

  /** Waits for the phone's pairing service, then pairs with {@code secret} or asks for the code. */
  private void await(String name, String secret, long ms) {
    try {
      int port = AdbPorts.announced(this, AdbPorts.PAIRING, name, ms);
      if (port == 0) {
        donePairing(
            name == null
                ? "No pairing code was opened"
                : "Android did not start pairing. Allow Wireless debugging on this network, then try again");
        return;
      }
      pairPort = port;
      if (secret != null) sendCode(secret);
      else askCode();
    } catch (InterruptedException ignored) {
    }
  }

  private void sendCode(String code) {
    getSystemService(NotificationManager.class).cancel(NOTE_PAIR);
    if (code.isEmpty()) {
      donePairing("That was no pairing code");
      return;
    }
    pairing = "Pairing";
    pool.execute(
        () -> {
          if (!tell("PAIR " + code)) donePairing("Not connected to the hub");
        });
  }

  private void donePairing(String problem) {
    pairing = problem;
    pairingBusy = false;
  }

  /** The code vanishes when the user leaves Settings, so it is typed into a notification. */
  private void askCode() {
    pairing = "Type the code into the notification";
    Intent reply = new Intent(this, RelayService.class).setAction(ACTION_CODE);
    int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
    Notification.Action action =
        new Notification.Action.Builder(null, "Enter code", PendingIntent.getForegroundService(this, 1, reply, flags))
            .addRemoteInput(new RemoteInput.Builder(KEY_CODE).setLabel("6-digit pairing code").build())
            .build();
    Notification n =
        new Notification.Builder(this, CHANNEL_PAIR)
            .setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
            .setContentTitle("Enter the pairing code")
            .setContentText("Type the 6 digits Android shows, without leaving that screen")
            .addAction(action)
            .build();
    getSystemService(NotificationManager.class).notify(NOTE_PAIR, n);
  }

  private static String random(int length) {
    String alphabet = "abcdefghijkmnpqrstuvwxyz23456789";
    SecureRandom r = new SecureRandom();
    StringBuilder b = new StringBuilder();
    for (int i = 0; i < length; i++) b.append(alphabet.charAt(r.nextInt(alphabet.length())));
    return b.toString();
  }

  // --- status ----------------------------------------------------------------------------

  private void set(Link l) {
    link = l;
    getSystemService(NotificationManager.class).notify(NOTE, note(status()));
  }

  private String status() {
    if (link != Link.CONNECTED) return "Connecting";
    return "device".equals(adb) ? "Connected" : "Connected, adb is not ready";
  }

  private Notification note(String text) {
    Hub hub = Hub.load(this);
    PendingIntent open =
        PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
    return new Notification.Builder(this, CHANNEL)
        .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
        .setContentTitle(hub == null ? "adbhub" : hub.host())
        .setContentText(text)
        .setContentIntent(open)
        .setOngoing(true)
        .build();
  }

  static boolean canNotify(Context ctx) {
    return Build.VERSION.SDK_INT < 33
        || ctx.checkSelfPermission("android.permission.POST_NOTIFICATIONS") == PackageManager.PERMISSION_GRANTED;
  }
}
