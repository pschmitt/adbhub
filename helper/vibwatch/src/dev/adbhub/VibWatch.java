package dev.adbhub;

import java.io.PrintStream;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.concurrent.Executor;

/**
 * Prints the device's vibrator on/off events, one per line, until its stdout
 * closes. Run as the adb shell user with app_process (like scrcpy-server):
 *
 *   CLASSPATH=/data/local/tmp/adbhub-vibwatch.jar app_process / dev.adbhub.VibWatch
 *
 * Output:
 *   # ready N                      N vibrators are watched
 *   # unsupported REASON           nothing can be watched (Android before 12, ...)
 *   EPOCH_MS MONO_MS ID 0|1        vibrator ID stopped (0) or started (1)
 *
 * It also exits when its stdin reaches end of file: adbhub keeps the shell
 * stream open, so closing it (the last viewer left) stops the watcher even
 * while the device is not vibrating. Run it by hand with stdin held open.
 *
 * The shell user holds ACCESS_VIBRATOR_STATE; the listener API is Android 12+.
 * Everything is reflection, so no android.jar is needed to compile.
 */
public final class VibWatch {
    private static final PrintStream OUT = System.out;

    private static synchronized void line(String text) {
        OUT.println(text);
        // PrintStream swallows IO errors: a closed pipe means adbhub is gone.
        if (OUT.checkError()) {
            Runtime.getRuntime().halt(0);
        }
    }

    private static Throwable root(Throwable t) {
        while ((t instanceof InvocationTargetException) && t.getCause() != null) {
            t = t.getCause();
        }
        return t;
    }

    public static void main(String[] args) {
        try {
            run();
        } catch (Throwable t) {
            Throwable r = root(t);
            line("# unsupported " + r.getClass().getSimpleName() + ": " + r.getMessage());
            System.exit(1);
        }
    }

    private static void run() throws Exception {
        Thread stdin = new Thread(() -> {
            try {
                while (System.in.read() >= 0) {
                    // adbhub sends nothing; this only waits for the end.
                }
            } catch (Exception e) {
                // the stream is gone either way
            }
            Runtime.getRuntime().halt(0);
        });
        stdin.setDaemon(true);
        stdin.start();
        int sdk = Class.forName("android.os.Build$VERSION").getField("SDK_INT").getInt(null);
        if (sdk < 31) {
            line("# unsupported Android " + sdk + " (API 31, Android 12, is needed)");
            System.exit(1);
        }
        Class<?> looper = Class.forName("android.os.Looper");
        looper.getMethod("prepareMainLooper").invoke(null);
        Class<?> at = Class.forName("android.app.ActivityThread");
        Object thread = at.getMethod("systemMain").invoke(null);
        Object ctx = at.getMethod("getSystemContext").invoke(thread);
        Object vm = ctx.getClass().getMethod("getSystemService", String.class)
            .invoke(ctx, "vibrator_manager");
        if (vm == null) {
            line("# unsupported no vibrator manager");
            System.exit(1);
        }
        int[] ids = (int[]) vm.getClass().getMethod("getVibratorIds").invoke(vm);
        if (ids.length == 0) {
            line("# unsupported the device has no vibrator");
            System.exit(1);
        }
        Class<?> listenerCls = Class.forName("android.os.Vibrator$OnVibratorStateChangedListener");
        Executor direct = Runnable::run;
        for (final int id : ids) {
            Object vib = vm.getClass().getMethod("getVibrator", int.class).invoke(vm, id);
            // hashCode, equals and toString must work, or registering hangs.
            Object proxy = Proxy.newProxyInstance(VibWatch.class.getClassLoader(),
                new Class<?>[] {listenerCls}, new InvocationHandler() {
                    public Object invoke(Object p, Method m, Object[] a) {
                        switch (m.getName()) {
                            case "hashCode":
                                return System.identityHashCode(p);
                            case "equals":
                                return p == a[0];
                            case "toString":
                                return "VibWatchListener";
                            case "onVibratorStateChanged":
                                line(System.currentTimeMillis() + " " + (System.nanoTime() / 1000000L)
                                    + " " + id + " " + (((Boolean) a[0]) ? 1 : 0));
                                return null;
                            default:
                                return null;
                        }
                    }
                });
            vib.getClass().getMethod("addVibratorStateListener", Executor.class, listenerCls)
                .invoke(vib, direct, proxy);
        }
        line("# ready " + ids.length);
        looper.getMethod("loop").invoke(null);
    }
}
