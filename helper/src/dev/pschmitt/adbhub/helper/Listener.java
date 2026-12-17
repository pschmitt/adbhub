package dev.pschmitt.adbhub.helper;

import android.app.ActivityOptions;
import android.app.Notification;
import android.app.PendingIntent;
import android.app.RemoteInput;
import android.content.ComponentName;
import android.content.Intent;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Build;
import android.os.Bundle;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONArray;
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
 *
 * <p>The same connection takes commands, one JSON object per line, each with
 * a client-chosen {@code "id"} that the {@code "result"} event echoes:
 * {@code dismiss}, {@code dismiss_all}, {@code open}, {@code action},
 * {@code reply} and {@code snooze} (see {@link #runCommand}).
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
  /** Runs client commands (binder calls) off the reader threads. */
  private final ExecutorService commands = Executors.newSingleThreadExecutor();

  private LocalServerSocket server;
  private LocalServerSocket appsServer;
  private Thread acceptor;
  private final PkgEvents pkgEvents = new PkgEvents(this);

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
    commands.shutdownNow();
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
    pkgEvents.start();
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
    pkgEvents.stop();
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

  /**
   * Reads the client's commands and drops it as soon as adbhub closes the
   * socket, not only on the next failed write.
   */
  private void watchDisconnect(LocalSocket sock, final OutputStream out) {
    Thread t = new Thread(() -> {
      try {
        BufferedReader in =
            new BufferedReader(
                new InputStreamReader(sock.getInputStream(), StandardCharsets.UTF_8));
        String line;
        while ((line = in.readLine()) != null) {
          final String cmd = line;
          commands.execute(() -> handleCommand(cmd, out));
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

  private void handleCommand(String line, final OutputStream out) {
    final JSONObject res = new JSONObject();
    try {
      JSONObject cmd = new JSONObject(line);
      res.put("event", "result");
      res.put("id", cmd.opt("id"));
      try {
        runCommand(cmd, res);
        res.put("ok", true);
      } catch (Exception e) {
        res.put("ok", false);
        res.put("error", String.valueOf(e.getMessage()));
      }
    } catch (Exception e) {
      Log.w(TAG, "bad command", e);
      return;
    }
    writer.execute(() -> {
      try {
        writeLine(out, res.toString());
      } catch (IOException e) {
        closeQuietly(out);
      }
    });
  }

  /** Executes one command; throws with a message the web UI shows. */
  private void runCommand(JSONObject cmd, JSONObject res) throws Exception {
    String name = cmd.optString("cmd");
    if (name.equals("dismiss_all")) {
      int n = 0;
      StatusBarNotification[] active = getActiveNotifications();
      if (active != null) {
        for (StatusBarNotification sbn : active) {
          if (!sbn.isClearable()) continue;
          cancelNotification(sbn.getKey());
          n++;
        }
      }
      res.put("count", n);
      return;
    }
    String key = cmd.optString("key");
    StatusBarNotification sbn = find(key);
    if (sbn == null) throw new Exception("the notification is gone");
    Notification n = sbn.getNotification();
    switch (name) {
      case "dismiss":
        if (!sbn.isClearable()) throw new Exception("this notification cannot be dismissed");
        cancelNotification(key);
        return;
      case "snooze":
        long ms = cmd.optLong("ms");
        if (ms < 60000L || ms > 7L * 24 * 3600 * 1000) throw new Exception("bad snooze time");
        snoozeNotification(key, ms);
        return;
      case "open":
        if (n.contentIntent == null) throw new Exception("this notification has no action on tap");
        send(n.contentIntent, null);
        return;
      case "action":
      case "reply":
        if (n.actions == null) throw new Exception("no such action");
        int idx = cmd.optInt("index", -1);
        if (idx < 0 || idx >= n.actions.length) throw new Exception("no such action");
        Notification.Action a = n.actions[idx];
        if (a.actionIntent == null) throw new Exception("this action has no intent");
        Intent fill = null;
        if (name.equals("reply")) {
          RemoteInput[] inputs = a.getRemoteInputs();
          if (inputs == null || inputs.length == 0) throw new Exception("this action takes no reply");
          Bundle results = new Bundle();
          for (RemoteInput ri : inputs) results.putCharSequence(ri.getResultKey(), cmd.optString("text"));
          fill = new Intent();
          RemoteInput.addResultsToIntent(inputs, fill, results);
          if (Build.VERSION.SDK_INT >= 28) {
            RemoteInput.setResultsSource(fill, RemoteInput.SOURCE_FREE_FORM_INPUT);
          }
        }
        send(a.actionIntent, fill);
        return;
      default:
        throw new Exception("unknown command " + name);
    }
  }

  private StatusBarNotification find(String key) {
    if (key == null || key.isEmpty()) return null;
    StatusBarNotification[] found = getActiveNotifications(new String[] {key});
    return found != null && found.length > 0 ? found[0] : null;
  }

  /** Sends a notification's PendingIntent, allowed to start an activity from the background. */
  private void send(PendingIntent pi, Intent fill) throws Exception {
    Bundle options = null;
    if (Build.VERSION.SDK_INT >= 34) {
      options =
          ActivityOptions.makeBasic()
              // MODE_BACKGROUND_ACTIVITY_ALLOWED (1): the constant is hidden in API 34.
              .setPendingIntentBackgroundActivityStartMode(1)
              .toBundle();
    }
    try {
      pi.send(this, 0, fill, null, null, null, options);
    } catch (PendingIntent.CanceledException e) {
      throw new Exception("the app cancelled this intent");
    }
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

  private String toJson(String event, StatusBarNotification sbn) {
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
      o.put("when", n.when);
      o.put("has_intent", n.contentIntent != null);
      if (n.category != null) o.put("category", n.category);
      if (n.getGroup() != null) o.put("group", n.getGroup());
      if (n.getChannelId() != null) o.put("channel", n.getChannelId());
      Integer importance = importanceOf(sbn.getKey());
      if (importance != null) o.put("importance", importance.intValue());
      if (n.actions != null) {
        JSONArray actions = new JSONArray();
        for (Notification.Action a : n.actions) {
          JSONObject ao = new JSONObject();
          ao.put("title", a.title == null ? "" : a.title.toString());
          ao.put("has_intent", a.actionIntent != null);
          RemoteInput[] ri = a.getRemoteInputs();
          if (ri != null && ri.length > 0) {
            ao.put("reply", true);
            CharSequence label = ri[0].getLabel();
            if (label != null) ao.put("reply_label", label.toString());
          }
          actions.put(ao);
        }
        o.put("actions", actions);
      }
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

  /** The ranking's importance (1 min .. 5 high), or null when unknown. */
  private Integer importanceOf(String key) {
    try {
      RankingMap map = getCurrentRanking();
      Ranking r = new Ranking();
      if (map != null && map.getRanking(key, r)) return r.getImportance();
    } catch (Exception ignored) {
    }
    return null;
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
