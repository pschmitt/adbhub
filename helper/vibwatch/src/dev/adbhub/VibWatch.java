package dev.adbhub;

import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.PrintStream;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.Executor;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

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
 *   L MONO_MS                      the vibration that started at MONO_MS is still
 *                                  running after LONG_MS (always printed, in order,
 *                                  before its stop line)
 *   I MONO_MS USAGE PKG PEAK MS    what the vibrator service says it plays (usage,
 *                                  calling package, strongest amplitude 0..1; "-" when
 *                                  unknown) for the vibration of an L line, and how
 *                                  long reading that took (ms). Always follows an L.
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

    /** A vibration still running after this long is "long": it gets an L and an I line. */
    private static final long LONG_MS = 25;
    /** Reading the service's state may take this long before the I line says "unknown". */
    private static final long INFO_TIMEOUT_MS = 150;

    private static final Set<Integer> ACTIVE = new HashSet<>();
    private static long startMono;
    private static long startSeq;
    private static final ScheduledExecutorService TIMER = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(r, "vibwatch-timer");
        t.setDaemon(true);
        return t;
    });
    private static Object vibratorService;
    private static java.lang.reflect.Method dumpMethod;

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

    /** Prints a state line; the first start of an idle device schedules its L check. */
    private static void state(int id, boolean on) {
        long mono = System.nanoTime() / 1000000L;
        synchronized (ACTIVE) {
            boolean idle = ACTIVE.isEmpty();
            if (on) {
                ACTIVE.add(id);
            } else {
                ACTIVE.remove(id);
            }
            line(System.currentTimeMillis() + " " + mono + " " + id + " " + (on ? 1 : 0));
            if (on && idle) {
                final long seq = ++startSeq;
                startMono = mono;
                TIMER.schedule(() -> checkLong(seq), LONG_MS, TimeUnit.MILLISECONDS);
            }
        }
    }

    private static void checkLong(long seq) {
        long mono;
        synchronized (ACTIVE) {
            if (seq != startSeq || ACTIVE.isEmpty()) {
                return;
            }
            mono = startMono;
            line("L " + mono);
        }
        String info = "- - -";
        long t0 = System.nanoTime();
        // On its own thread: a service that never answers must not stall later checks.
        final String[] result = {info};
        Thread reader = new Thread(() -> {
            try {
                result[0] = readInfo();
            } catch (Throwable t) {
                // unknown: the hub forwards the vibration as it is
            }
        }, "vibwatch-info");
        reader.setDaemon(true);
        reader.start();
        try {
            reader.join(INFO_TIMEOUT_MS + 50);
        } catch (InterruptedException e) {
            // go on with what is known
        }
        info = result[0];
        line("I " + mono + " " + info + " " + ((System.nanoTime() - t0) / 1000000L));
    }

    private static final Pattern USAGE = Pattern.compile("[uU]sage=([A-Z_]+)");
    private static final Pattern PKG = Pattern.compile("opPkg=([^,\\s}]+)");
    private static final Pattern AMP = Pattern.compile("mplitude=([0-9.]+)");

    /** The service's current vibration as "USAGE PKG PEAK" ("-" where unknown). */
    private static String readInfo() throws Exception {
        if (vibratorService == null) {
            Class<?> sm = Class.forName("android.os.ServiceManager");
            vibratorService = sm.getMethod("getService", String.class).invoke(null, "vibrator_manager");
            dumpMethod = Class.forName("android.os.IBinder")
                .getMethod("dump", FileDescriptor.class, String[].class);
        }
        Class<?> os = Class.forName("android.system.Os");
        final FileDescriptor[] pipe = (FileDescriptor[]) os.getMethod("pipe").invoke(null);
        Thread dump = new Thread(() -> {
            try {
                dumpMethod.invoke(vibratorService, pipe[1], new String[0]);
            } catch (Throwable t) {
                // the reader ends with the pipe
            }
            try {
                Class.forName("android.system.Os").getMethod("close", FileDescriptor.class)
                    .invoke(null, pipe[1]);
            } catch (Throwable t) {
                // nothing to do
            }
        }, "vibwatch-dump");
        dump.setDaemon(true);
        dump.start();
        final InputStream is = new FileInputStream(pipe[0]);
        StringBuilder cur = new StringBuilder();
        StringBuilder pending = new StringBuilder();
        boolean in = false;
        boolean done = false;
        byte[] buf = new byte[8192];
        long deadline = System.nanoTime() + INFO_TIMEOUT_MS * 1000000L;
        int n;
        while (!done && System.nanoTime() < deadline && (n = is.read(buf)) > 0) {
            pending.append(new String(buf, 0, n, "UTF-8"));
            int nl;
            while (!done && (nl = pending.indexOf("\n")) >= 0) {
                String l = pending.substring(0, nl);
                pending.delete(0, nl + 1);
                if (!in) {
                    in = l.trim().equals("CurrentVibration:");
                } else if (l.trim().equals("NextVibration:")) {
                    done = true;
                } else {
                    cur.append(l).append('\n');
                }
            }
        }
        // The service blocks on a full pipe: drain the rest of the dump (about
        // 90 KB of history) in the background instead of waiting for it.
        Thread drain = new Thread(() -> {
            try {
                byte[] b = new byte[8192];
                while (is.read(b) > 0) {
                    // discard
                }
                is.close();
            } catch (Throwable t) {
                // nothing to do
            }
        }, "vibwatch-drain");
        drain.setDaemon(true);
        drain.start();
        if (!done) {
            return "- - -";
        }
        String text = cur.toString();
        String usage = first(USAGE, text);
        String pkg = first(PKG, text);
        double peak = -1;
        Matcher m = AMP.matcher(text);
        while (m.find()) {
            try {
                peak = Math.max(peak, Double.parseDouble(m.group(1)));
            } catch (NumberFormatException e) {
                // ignore
            }
        }
        return usage + " " + pkg + " " + (peak < 0 ? "-" : String.format(java.util.Locale.ROOT, "%.2f", peak));
    }

    private static String first(Pattern p, String text) {
        Matcher m = p.matcher(text);
        return m.find() ? m.group(1) : "-";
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
                                state(id, (Boolean) a[0]);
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
