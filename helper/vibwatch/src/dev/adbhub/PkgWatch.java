package dev.adbhub;

import android.os.IBinder;
import java.io.PrintStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.List;

/**
 * Prints which packages changed (installed, removed, updated, enabled or
 * disabled), one line per package, until its stdout or stdin closes. Run as the
 * adb shell user with app_process (like VibWatch, same jar):
 *
 *   CLASSPATH=/data/local/tmp/adbhub-vibwatch.jar app_process / dev.adbhub.PkgWatch [-v] [INTERVAL_MS]
 *
 * It polls the package manager's change log (IPackageManager.getChangedPackages,
 * API 26+): a sequence number that grows with every change and the names of the
 * packages that changed since the number given. A poll is one cheap binder call,
 * so this needs no broadcast receiver (which needs a Context and a registered
 * receiver in a process that has no app behind it) and works on Android 8 to 17
 * alike. The log does not say what happened to a package, only that something
 * did; the reader asks the device what is there now.
 *
 *   # ready SDK                      watching (changes before it are not reported)
 *   # unsupported REASON             nothing can be watched
 *   pkg changed PACKAGE EPOCH_MS
 *
 * -v also prints every poll's sequence number as "# seq N". Reflection only, so
 * only android.jar is needed to compile.
 */
public final class PkgWatch {
    private static final PrintStream OUT = System.out;
    private static final long DEFAULT_INTERVAL_MS = 2000;
    private static final int USER = 0;
    private static boolean verbose;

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

    private static Object pm;
    private static Method getChanged;

    /** One poll: the ChangedPackages since {@code seq}, or null for none. */
    private static Object poll(int seq) throws Exception {
        Object[] args = getChanged.getParameterTypes().length == 2
            ? new Object[] {seq, USER}
            : new Object[] {seq};
        return getChanged.invoke(pm, args);
    }

    public static void main(String[] args) {
        long interval = DEFAULT_INTERVAL_MS;
        for (String a : args) {
            if (a.equals("-v")) {
                verbose = true;
            } else {
                try {
                    interval = Math.max(500, Long.parseLong(a));
                } catch (NumberFormatException e) {
                    // not an interval: ignored
                }
            }
        }
        try {
            run(interval);
        } catch (Throwable t) {
            Throwable r = root(t);
            line("# unsupported " + r.getClass().getSimpleName() + ": " + r.getMessage());
            System.exit(1);
        }
    }

    @SuppressWarnings("unchecked")
    private static void run(long interval) throws Exception {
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
        if (sdk < 26) {
            line("# unsupported Android " + sdk + " (API 26, Android 8, is needed)");
            System.exit(1);
        }
        IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
            .getMethod("getService", String.class).invoke(null, "package");
        if (binder == null) {
            line("# unsupported no package service");
            System.exit(1);
        }
        pm = Class.forName("android.content.pm.IPackageManager$Stub")
            .getMethod("asInterface", IBinder.class).invoke(null, binder);
        for (Method m : pm.getClass().getMethods()) {
            if (m.getName().equals("getChangedPackages")) {
                getChanged = m;
            }
        }
        if (getChanged == null) {
            line("# unsupported no getChangedPackages");
            System.exit(1);
        }
        // The first poll (from 0) returns every change since boot: only its
        // sequence number is wanted, as the point to watch from.
        int seq = 0;
        Object first = poll(0);
        Method getSeq = null;
        Method getNames = null;
        if (first != null) {
            getSeq = first.getClass().getMethod("getSequenceNumber");
            getNames = first.getClass().getMethod("getPackageNames");
            seq = ((Number) getSeq.invoke(first)).intValue();
        }
        line("# ready " + sdk);
        while (true) {
            Thread.sleep(interval);
            Object changed = poll(seq);
            if (verbose) {
                line("# seq " + seq);
            }
            if (changed == null) {
                continue;
            }
            if (getSeq == null) {
                getSeq = changed.getClass().getMethod("getSequenceNumber");
                getNames = changed.getClass().getMethod("getPackageNames");
            }
            seq = ((Number) getSeq.invoke(changed)).intValue();
            long epoch = System.currentTimeMillis();
            for (String name : (List<String>) getNames.invoke(changed)) {
                line("pkg changed " + name + " " + epoch);
            }
        }
    }
}
