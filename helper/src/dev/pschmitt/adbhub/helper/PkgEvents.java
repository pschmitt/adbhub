package dev.pschmitt.adbhub.helper;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Build;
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
import org.json.JSONObject;

/**
 * Package changes as JSON lines on the abstract socket {@code adbhub-pkgs}.
 *
 * <p>A runtime-registered receiver (a manifest receiver does not get these
 * implicit broadcasts since Android 8) for package added, removed, replaced,
 * changed, fully removed, suspended and unsuspended. Every line:
 * {@code {"event":"pkg","kind":"added|removed|replaced|changed|fully_removed|
 * suspended|unsuspended","package":..., "replacing":bool, "uid":n, "user":n,
 * "t":ms}} plus {@code "whole":bool} for {@code changed} (the package itself,
 * not only some component, was enabled or disabled) and, unless the package
 * is gone, {@code "info"} ({@code label, version_name, version_code,
 * enabled, system, launchable}). A connection first gets
 * {@code {"event":"ready"}}. Only adb (root or shell) may connect.
 */
final class PkgEvents {
  private static final String TAG = "adbhub";
  static final String SOCKET = "adbhub-pkgs";
  // Intent.ACTION_PACKAGES_(UN)SUSPENDED are hidden API.
  private static final String SUSPENDED = "android.intent.action.PACKAGES_SUSPENDED";
  private static final String UNSUSPENDED = "android.intent.action.PACKAGES_UNSUSPENDED";

  private final Context ctx;
  private final List<OutputStream> clients = new CopyOnWriteArrayList<>();
  /** Serializes package lookups and socket writes off the main thread. */
  private final ExecutorService worker = Executors.newSingleThreadExecutor();

  private LocalServerSocket server;
  private BroadcastReceiver receiver;

  PkgEvents(Context ctx) {
    this.ctx = ctx;
  }

  synchronized void start() {
    if (server != null) return;
    try {
      server = new LocalServerSocket(SOCKET);
    } catch (IOException e) {
      Log.w(TAG, "cannot listen on @" + SOCKET, e);
      return;
    }
    final LocalServerSocket s = server;
    Thread t = new Thread(() -> acceptLoop(s), "adbhub-pkgs-accept");
    t.setDaemon(true);
    t.start();

    receiver =
        new BroadcastReceiver() {
          @Override
          public void onReceive(Context c, Intent intent) {
            handle(intent);
          }
        };
    IntentFilter pkg = new IntentFilter();
    pkg.addAction(Intent.ACTION_PACKAGE_ADDED);
    pkg.addAction(Intent.ACTION_PACKAGE_REMOVED);
    pkg.addAction(Intent.ACTION_PACKAGE_REPLACED);
    pkg.addAction(Intent.ACTION_PACKAGE_CHANGED);
    pkg.addAction(Intent.ACTION_PACKAGE_FULLY_REMOVED);
    pkg.addDataScheme("package");
    IntentFilter suspend = new IntentFilter();
    suspend.addAction(SUSPENDED);
    suspend.addAction(UNSUSPENDED);
    register(pkg);
    register(suspend);
  }

  private void register(IntentFilter f) {
    try {
      if (Build.VERSION.SDK_INT >= 33) {
        // System broadcasts; the flag is required from API 34.
        ctx.registerReceiver(receiver, f, Context.RECEIVER_EXPORTED);
      } else {
        ctx.registerReceiver(receiver, f);
      }
    } catch (Exception e) {
      Log.w(TAG, "registering the package receiver", e);
    }
  }

  synchronized void stop() {
    if (server == null) return;
    try {
      ctx.unregisterReceiver(receiver);
    } catch (Exception ignored) {
    }
    receiver = null;
    try {
      server.close();
    } catch (IOException ignored) {
    }
    server = null;
    for (OutputStream out : clients) {
      try {
        out.close();
      } catch (IOException ignored) {
      }
    }
    clients.clear();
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
        worker.execute(
            () -> {
              try {
                writeLine(out, "{\"event\":\"ready\"}");
                clients.add(out);
                watchDisconnect(sock, out);
              } catch (IOException e) {
                close(out);
              }
            });
      } catch (IOException e) {
        Log.w(TAG, "accept", e);
      }
    }
  }

  /** Drops the client as soon as adbhub closes the socket. */
  private void watchDisconnect(final LocalSocket sock, final OutputStream out) {
    Thread t =
        new Thread(
            () -> {
              try {
                BufferedReader in =
                    new BufferedReader(
                        new InputStreamReader(sock.getInputStream(), StandardCharsets.UTF_8));
                while (in.readLine() != null) {
                  // No commands here.
                }
              } catch (IOException ignored) {
              }
              clients.remove(out);
              close(out);
            },
            "adbhub-pkgs-watch");
    t.setDaemon(true);
    t.start();
  }

  private void handle(Intent intent) {
    final String action = intent.getAction();
    if (action == null || clients.isEmpty()) return;
    final int uid = intent.getIntExtra(Intent.EXTRA_UID, -1);
    final boolean replacing = intent.getBooleanExtra(Intent.EXTRA_REPLACING, false);
    final long now = System.currentTimeMillis();
    switch (action) {
      case SUSPENDED:
      case UNSUSPENDED:
        String[] list = intent.getStringArrayExtra(Intent.EXTRA_CHANGED_PACKAGE_LIST);
        if (list == null) return;
        final String kind = action.equals(SUSPENDED) ? "suspended" : "unsuspended";
        for (final String p : list) emit(kind, p, false, uid, now, null);
        return;
      default:
    }
    if (intent.getData() == null) return;
    final String pkg = intent.getData().getSchemeSpecificPart();
    if (pkg == null || pkg.isEmpty()) return;
    final String kind;
    Boolean whole = null;
    switch (action) {
      case Intent.ACTION_PACKAGE_ADDED:
        kind = "added";
        break;
      case Intent.ACTION_PACKAGE_REMOVED:
        kind = "removed";
        break;
      case Intent.ACTION_PACKAGE_REPLACED:
        kind = "replaced";
        break;
      case Intent.ACTION_PACKAGE_FULLY_REMOVED:
        kind = "fully_removed";
        break;
      case Intent.ACTION_PACKAGE_CHANGED:
        kind = "changed";
        String[] comps = intent.getStringArrayExtra(Intent.EXTRA_CHANGED_COMPONENT_NAME_LIST);
        boolean w = comps == null;
        if (comps != null) {
          for (String c : comps) {
            if (pkg.equals(c)) w = true;
          }
        }
        whole = w;
        break;
      default:
        return;
    }
    emit(kind, pkg, replacing, uid, now, whole);
  }

  private void emit(
      final String kind,
      final String pkg,
      final boolean replacing,
      final int uid,
      final long now,
      final Boolean whole) {
    worker.execute(
        () -> {
          try {
            JSONObject o = new JSONObject();
            o.put("event", "pkg");
            o.put("kind", kind);
            o.put("package", pkg);
            o.put("replacing", replacing);
            o.put("uid", uid);
            o.put("user", uid < 0 ? 0 : uid / 100000);
            o.put("t", now);
            if (whole != null) o.put("whole", whole.booleanValue());
            if (!kind.equals("removed") && !kind.equals("fully_removed")) {
              JSONObject info = info(pkg);
              if (info != null) o.put("info", info);
            }
            String line = o.toString();
            for (OutputStream out : clients) {
              try {
                writeLine(out, line);
              } catch (IOException e) {
                clients.remove(out);
                close(out);
              }
            }
          } catch (Exception e) {
            Log.w(TAG, "pkg event", e);
          }
        });
  }

  /** What the package manager says about {@code pkg} now, or null when it is gone. */
  private JSONObject info(String pkg) {
    try {
      PackageManager pm = ctx.getPackageManager();
      PackageInfo pi = pm.getPackageInfo(pkg, 0);
      ApplicationInfo ai = pi.applicationInfo;
      JSONObject o = new JSONObject();
      o.put("label", ai == null ? pkg : String.valueOf(pm.getApplicationLabel(ai)));
      o.put("version_name", pi.versionName == null ? "" : pi.versionName);
      long code = Build.VERSION.SDK_INT >= 28 ? pi.getLongVersionCode() : pi.versionCode;
      o.put("version_code", code);
      o.put("enabled", ai != null && ai.enabled);
      o.put("system", ai != null && (ai.flags & ApplicationInfo.FLAG_SYSTEM) != 0);
      o.put("launchable", pm.getLaunchIntentForPackage(pkg) != null);
      return o;
    } catch (Exception e) {
      return null;
    }
  }

  private static void writeLine(OutputStream out, String line) throws IOException {
    out.write((line + "\n").getBytes(StandardCharsets.UTF_8));
    out.flush();
  }

  private static void close(OutputStream out) {
    try {
      out.close();
    } catch (IOException ignored) {
    }
  }
}
