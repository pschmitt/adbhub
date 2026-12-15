package dev.pschmitt.adbhub.helper;

import android.app.Notification;
import android.content.ComponentName;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Bundle;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONObject;

/**
 * Streams notification events as JSON lines on the abstract socket
 * {@code adbhub-notify}, which adbhub opens through adb
 * ({@code localabstract:adbhub-notify}).
 *
 * <p>Only adb may connect: the peer must be root (rooted adbd) or the shell
 * user (2000), so other apps on the device cannot read notifications here.
 * A new connection first gets every active notification ({@code "snapshot"}),
 * then {@code "ready"}, then {@code "posted"} and {@code "removed"} events.
 */
public final class Listener extends NotificationListenerService {
  private static final String TAG = "adbhub";
  private static final String SOCKET = "adbhub-notify";
  private static final String APPS_SOCKET = "adbhub-apps";
  private static final int ICON_SIZE = 192;
  private static final int MAX_TEXT = 2000;

  /** Number of adbhub connections on the notification socket, for the status screen. */
  static volatile int clientCount;
  /** Whether the notification socket is listening. */
  static volatile boolean serving;

  private final List<OutputStream> clients = new CopyOnWriteArrayList<>();
  /** Serializes all socket writes off the main thread. */
  private final ExecutorService writer = Executors.newSingleThreadExecutor();

  private LocalServerSocket server;
  private LocalServerSocket appsServer;
  private Thread acceptor;

  @Override
  public void onListenerConnected() {
    startServer();
  }

  @Override
  public void onListenerDisconnected() {
    stopServer();
    requestRebind(new ComponentName(this, Listener.class));
  }

  @Override
  public void onDestroy() {
    stopServer();
    writer.shutdownNow();
    super.onDestroy();
  }

  @Override
  public void onNotificationPosted(StatusBarNotification sbn) {
    broadcast(toJson("posted", sbn));
  }

  @Override
  public void onNotificationRemoved(StatusBarNotification sbn) {
    try {
      JSONObject o = new JSONObject();
      o.put("event", "removed");
      o.put("key", sbn.getKey());
      o.put("pkg", sbn.getPackageName());
      broadcast(o.toString());
    } catch (Exception e) {
      Log.w(TAG, "removed event", e);
    }
  }

  private synchronized void startServer() {
    if (server != null) return;
    try {
      server = new LocalServerSocket(SOCKET);
    } catch (IOException e) {
      Log.w(TAG, "cannot listen on @" + SOCKET, e);
      return;
    }
    final LocalServerSocket s = server;
    acceptor = new Thread(() -> acceptLoop(s), "adbhub-notify-accept");
    acceptor.setDaemon(true);
    acceptor.start();
    serving = true;
    startAppsServer();
  }

  /**
   * {@code adbhub-apps}: on connect, writes the launchable apps with icons
   * (see {@link AppList}) and closes. Unlike app_process as the shell user,
   * the service has a real package identity, so icon loading works unrooted.
   */
  private void startAppsServer() {
    try {
      appsServer = new LocalServerSocket(APPS_SOCKET);
    } catch (IOException e) {
      Log.w(TAG, "cannot listen on @" + APPS_SOCKET, e);
      return;
    }
    final LocalServerSocket s = appsServer;
    Thread t = new Thread(() -> appsLoop(s), "adbhub-apps-accept");
    t.setDaemon(true);
    t.start();
  }

  private void appsLoop(LocalServerSocket s) {
    while (true) {
      final LocalSocket sock;
      try {
        sock = s.accept();
      } catch (IOException e) {
        return; // closed
      }
      Thread t = new Thread(() -> serveApps(sock), "adbhub-apps-serve");
      t.setDaemon(true);
      t.start();
    }
  }

  private void serveApps(LocalSocket sock) {
    try {
      int uid = sock.getPeerCredentials().getUid();
      if (uid != 0 && uid != 2000) {
        Log.w(TAG, "refusing peer uid " + uid);
        return;
      }
      OutputStream out = new java.io.BufferedOutputStream(sock.getOutputStream());
      AppList.write(this, ICON_SIZE, out);
      out.flush();
    } catch (Exception e) {
      Log.w(TAG, "apps", e);
    } finally {
      try {
        sock.close();
      } catch (IOException ignored) {
      }
    }
  }

  private synchronized void stopServer() {
    if (server == null) return;
    serving = false;
    try {
      server.close();
    } catch (IOException ignored) {
    }
    server = null;
    if (appsServer != null) {
      try {
        appsServer.close();
      } catch (IOException ignored) {
      }
      appsServer = null;
    }
    for (OutputStream out : clients) closeQuietly(out);
    clients.clear();
    clientCount = 0;
  }

  private void acceptLoop(LocalServerSocket s) {
    while (true) {
      final LocalSocket sock;
      try {
        sock = s.accept();
      } catch (IOException e) {
        return; // closed
      }
      try {
        int uid = sock.getPeerCredentials().getUid();
        if (uid != 0 && uid != 2000) {
          Log.w(TAG, "refusing peer uid " + uid);
          sock.close();
          continue;
        }
        final OutputStream out = sock.getOutputStream();
        writer.execute(() -> sendSnapshot(sock, out));
      } catch (IOException e) {
        Log.w(TAG, "accept", e);
      }
    }
  }

  private void sendSnapshot(LocalSocket sock, OutputStream out) {
    try {
      StatusBarNotification[] active = getActiveNotifications();
      if (active != null) {
        for (StatusBarNotification sbn : active) writeLine(out, toJson("snapshot", sbn));
      }
      writeLine(out, "{\"event\":\"ready\"}");
      clients.add(out);
      clientCount = clients.size();
      watchDisconnect(sock, out);
    } catch (Exception e) {
      closeQuietly(out);
    }
  }

  private void broadcast(final String line) {
    if (line == null || clients.isEmpty()) return;
    writer.execute(() -> {
      for (OutputStream out : clients) {
        try {
          writeLine(out, line);
        } catch (IOException e) {
          clients.remove(out);
          clientCount = clients.size();
          closeQuietly(out);
        }
      }
    });
  }

  /** Drops the client as soon as adbhub closes the socket, not only on the next failed write. */
  private void watchDisconnect(LocalSocket sock, OutputStream out) {
    Thread t = new Thread(() -> {
      try {
        java.io.InputStream in = sock.getInputStream();
        while (in.read() >= 0) {
          // adbhub sends nothing; discard
        }
      } catch (IOException ignored) {
      }
      clients.remove(out);
      clientCount = clients.size();
      closeQuietly(out);
    }, "adbhub-notify-watch");
    t.setDaemon(true);
    t.start();
  }

  private static void writeLine(OutputStream out, String line) throws IOException {
    out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
    out.flush();
  }

  private static void closeQuietly(OutputStream out) {
    try {
      out.close();
    } catch (IOException ignored) {
    }
  }

  private static String toJson(String event, StatusBarNotification sbn) {
    try {
      Notification n = sbn.getNotification();
      Bundle x = n.extras;
      JSONObject o = new JSONObject();
      o.put("event", event);
      o.put("key", sbn.getKey());
      o.put("pkg", sbn.getPackageName());
      o.put("post_time", sbn.getPostTime());
      o.put("ongoing", sbn.isOngoing());
      o.put("clearable", sbn.isClearable());
      o.put("group_summary", (n.flags & Notification.FLAG_GROUP_SUMMARY) != 0);
      if (n.category != null) o.put("category", n.category);
      putText(o, "title", x, Notification.EXTRA_TITLE);
      putText(o, "text", x, Notification.EXTRA_TEXT);
      putText(o, "big_text", x, Notification.EXTRA_BIG_TEXT);
      putText(o, "sub_text", x, Notification.EXTRA_SUB_TEXT);
      return o.toString();
    } catch (Exception e) {
      Log.w(TAG, "serialize", e);
      return null;
    }
  }

  private static void putText(JSONObject o, String name, Bundle extras, String key)
      throws Exception {
    if (extras == null) return;
    CharSequence cs = extras.getCharSequence(key);
    if (cs == null) return;
    String s = cs.toString();
    o.put(name, s.length() > MAX_TEXT ? s.substring(0, MAX_TEXT) : s);
  }
}
