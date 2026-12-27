package dev.pschmitt.adbhub.helper;

import android.content.ComponentName;
import android.content.Context;
import android.content.ServiceConnection;
import android.content.pm.PackageManager;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Parcel;
import android.util.Log;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import rikka.shizuku.Shizuku;

/**
 * Shell access through Shizuku (or Sui), when the device has it: lets the
 * helper set itself up without adb. Entirely optional; every caller must work
 * without it.
 */
final class Shell {
  private static final String TAG = "adbhub";
  private static final String SHIZUKU_PKG = "moe.shizuku.privileged.api";
  private static final int REQUEST = 0xadb;

  enum State {
    /** Neither the Shizuku app nor a running service. */
    MISSING,
    /** Installed, but its service is not started. */
    STOPPED,
    /** Running; the user has not been asked yet, or said no once. */
    NOT_ALLOWED,
    /** The user refused for good: only the Shizuku app can change it. */
    DENIED,
    READY
  }

  interface Callback {
    /** On the main thread; exit code -1 means the command could not be run. */
    void done(int exit, String output);
  }

  private static final Handler MAIN = new Handler(Looper.getMainLooper());
  private static final ExecutorService CALLS = Executors.newSingleThreadExecutor();

  private Shell() {}

  static State state(Context ctx) {
    try {
      if (!Shizuku.pingBinder()) return installed(ctx) ? State.STOPPED : State.MISSING;
      if (Shizuku.isPreV11()) return State.STOPPED;
      if (Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED) return State.READY;
      return Shizuku.shouldShowRequestPermissionRationale() ? State.DENIED : State.NOT_ALLOWED;
    } catch (RuntimeException e) {
      // The service can die between the calls above.
      Log.w(TAG, "shizuku state", e);
      return State.STOPPED;
    }
  }

  static void requestPermission() {
    try {
      Shizuku.requestPermission(REQUEST);
    } catch (RuntimeException e) {
      Log.w(TAG, "shizuku permission", e);
    }
  }

  /** Opens the Shizuku app; false when there is none (Sui has no app). */
  static boolean openApp(Context ctx) {
    android.content.Intent i = ctx.getPackageManager().getLaunchIntentForPackage(SHIZUKU_PKG);
    if (i == null) return false;
    ctx.startActivity(i);
    return true;
  }

  private static boolean installed(Context ctx) {
    try {
      ctx.getPackageManager().getPackageInfo(SHIZUKU_PKG, 0);
      return true;
    } catch (PackageManager.NameNotFoundException e) {
      return false;
    }
  }

  /** Runs {@code argv} as the shell user. Needs {@link State#READY}. */
  static void run(Context ctx, Callback cb, String... argv) {
    final Shizuku.UserServiceArgs args =
        new Shizuku.UserServiceArgs(new ComponentName(ctx.getPackageName(), ShellService.class.getName()))
            .daemon(false)
            .processNameSuffix("shell")
            .version(versionCode(ctx));
    ServiceConnection conn =
        new ServiceConnection() {
          private boolean called;

          @Override
          public void onServiceConnected(ComponentName name, IBinder binder) {
            if (called) return;
            called = true;
            CALLS.execute(() -> call(binder, argv, (exit, out) -> {
              unbind(args, this);
              cb.done(exit, out);
            }));
          }

          @Override
          public void onServiceDisconnected(ComponentName name) {}
        };
    try {
      Shizuku.bindUserService(args, conn);
    } catch (RuntimeException e) {
      MAIN.post(() -> cb.done(-1, String.valueOf(e.getMessage())));
    }
  }

  private static void call(IBinder binder, String[] argv, Callback cb) {
    Parcel data = Parcel.obtain();
    Parcel reply = Parcel.obtain();
    int exit = -1;
    String out;
    try {
      data.writeStringArray(argv);
      if (binder.transact(ShellService.RUN, data, reply, 0)) {
        exit = reply.readInt();
        out = reply.readString();
      } else {
        out = "the shell service refused the call";
      }
    } catch (Exception e) {
      out = String.valueOf(e.getMessage());
    } finally {
      data.recycle();
      reply.recycle();
    }
    final int code = exit;
    final String text = out;
    MAIN.post(() -> cb.done(code, text));
  }

  private static void unbind(Shizuku.UserServiceArgs args, ServiceConnection conn) {
    try {
      Shizuku.unbindUserService(args, conn, true);
    } catch (RuntimeException e) {
      Log.w(TAG, "shizuku unbind", e);
    }
  }

  private static int versionCode(Context ctx) {
    try {
      return ctx.getPackageManager().getPackageInfo(ctx.getPackageName(), 0).versionCode;
    } catch (PackageManager.NameNotFoundException e) {
      return 1;
    }
  }
}
