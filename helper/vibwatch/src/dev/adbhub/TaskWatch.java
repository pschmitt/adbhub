package dev.adbhub;

import android.app.ActivityManager;
import android.app.TaskStackListener;
import android.content.ComponentName;
import java.io.PrintStream;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Prints what happens to the device's tasks (apps) per display, one line per
 * change, until its stdout or stdin closes. Run as the adb shell user with
 * app_process (like VibWatch, same jar):
 *
 *   CLASSPATH=/data/local/tmp/adbhub-vibwatch.jar app_process / dev.adbhub.TaskWatch [-v]
 *
 * It registers an ITaskStackListener with the activity task manager (shell holds
 * MANAGE_ACTIVITY_TASKS) and, on every callback, reads the task list and prints
 * the difference to what it printed before:
 *
 *   # ready SDK                      watching (the tasks of the moment come before it)
 *   # unsupported REASON             nothing can be watched
 *   task DISPLAY TASK PKG KIND EPOCH_MS [home]
 *       "home" ends the line for a launcher task (the screen an app's task leaves
 *       to when it goes to the back).
 *       KIND is front   the task is now the top (most recent) task of DISPLAY
 *            back    it is on DISPLAY but not the top one (another task is on
 *                    top, or it moved to the back: Android's reaction to Back at a
 *                    launcher root activity)
 *            removed it is gone from DISPLAY (finished, or moved to another display)
 *
 * -v also prints the raw callbacks as "# event NAME ARGS". Everything is
 * reflection, so only android.jar is needed to compile; TaskStackListener is a
 * compile-time stand-in (helper/vibwatch/stubs) that is not part of the dex.
 */
public final class TaskWatch {
    private static final PrintStream OUT = System.out;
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

    /** What is known of a task between two snapshots. */
    private static final class Task {
        int display;
        String pkg;
        boolean top;
        /** A home (launcher) task: what shows when the app's task went to the back. */
        boolean home;
    }

    private static final Map<Integer, Task> KNOWN = new HashMap<>();
    private static Object atm;
    private static Method getTasks;
    private static final AtomicBoolean PENDING = new AtomicBoolean();
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "taskwatch-snap");
        t.setDaemon(true);
        return t;
    });

    /** Asks for a snapshot; callbacks arriving while one is queued share it. */
    private static void poke(String what) {
        if (verbose) {
            line("# event " + what + " " + System.currentTimeMillis());
        }
        if (PENDING.compareAndSet(false, true)) {
            WORKER.execute(() -> {
                PENDING.set(false);
                try {
                    snapshot();
                } catch (Throwable t) {
                    Throwable r = root(t);
                    line("# error " + r.getClass().getSimpleName() + ": " + r.getMessage());
                }
            });
        }
    }

    private static Object field(Object o, String name) {
        try {
            Field f = o.getClass().getField(name);
            return f.get(o);
        } catch (Throwable t) {
            return null;
        }
    }

    private static String packageOf(Object info) {
        for (String f : new String[] {"topActivity", "baseActivity"}) {
            Object c = field(info, f);
            if (c instanceof ComponentName) {
                return ((ComponentName) c).getPackageName();
            }
        }
        Object intent = field(info, "baseIntent");
        if (intent instanceof android.content.Intent) {
            ComponentName c = ((android.content.Intent) intent).getComponent();
            if (c != null) {
                return c.getPackageName();
            }
        }
        return "-";
    }

    /** ACTIVITY_TYPE_HOME of WindowConfiguration. */
    private static boolean isHome(Object info) {
        try {
            Object cfg = field(info, "configuration");
            Object win = field(cfg, "windowConfiguration");
            Object type = win.getClass().getMethod("getActivityType").invoke(win);
            return ((Number) type).intValue() == 2;
        } catch (Throwable t) {
            return false;
        }
    }

    @SuppressWarnings("unchecked")
    private static List<Object> tasks() throws Exception {
        Class<?>[] types = getTasks.getParameterTypes();
        Object[] args = new Object[types.length];
        int ints = 0;
        for (int i = 0; i < types.length; i++) {
            if (types[i] == int.class) {
                // (maxNum, ..., displayId): the last int is the display filter, all displays
                args[i] = ints == 0 ? Integer.valueOf(200) : Integer.valueOf(-1);
                ints++;
            } else if (types[i] == boolean.class) {
                args[i] = Boolean.FALSE;
            }
        }
        return (List<Object>) getTasks.invoke(atm, args);
    }

    private static synchronized void snapshot() throws Exception {
        long epoch = System.currentTimeMillis();
        Map<Integer, Task> now = new LinkedHashMap<>();
        Map<Integer, Boolean> displayHasTop = new HashMap<>();
        for (Object info : tasks()) {
            int id = ((Number) field(info, "taskId")).intValue();
            Object d = field(info, "displayId");
            int display = d instanceof Number ? ((Number) d).intValue() : 0;
            Task t = new Task();
            t.display = display;
            t.pkg = packageOf(info);
            t.home = isHome(info);
            // The list is most recently active first: a display's first task is its top.
            // (isVisible is no help: it is false for every task while the screen is off.)
            t.top = !displayHasTop.containsKey(display);
            if (t.top) {
                displayHasTop.put(display, Boolean.TRUE);
            }
            now.put(id, t);
            if (verbose) {
                line("# task " + display + " " + id + " " + t.pkg + (t.top ? " top" : "") + " " + epoch);
            }
        }
        for (Map.Entry<Integer, Task> e : new HashMap<>(KNOWN).entrySet()) {
            Task old = e.getValue();
            Task cur = now.get(e.getKey());
            if (cur == null || cur.display != old.display) {
                emit(old, e.getKey(), "removed", epoch);
                KNOWN.remove(e.getKey());
            }
        }
        for (Map.Entry<Integer, Task> e : now.entrySet()) {
            Task old = KNOWN.get(e.getKey());
            Task cur = e.getValue();
            if (old == null || old.top != cur.top) {
                emit(cur, e.getKey(), cur.top ? "front" : "back", epoch);
            }
            KNOWN.put(e.getKey(), cur);
        }
    }

    private static void emit(Task t, int id, String kind, long epoch) {
        line("task " + t.display + " " + id + " " + t.pkg + " " + kind + " " + epoch
            + (t.home ? " home" : ""));
    }

    public static void main(String[] args) {
        verbose = args.length > 0 && args[0].equals("-v");
        try {
            run();
        } catch (Throwable t) {
            Throwable r = root(t);
            line("# unsupported " + r.getClass().getSimpleName() + ": " + r.getMessage());
            System.exit(1);
        }
    }

    /** Every callback that may change the task list asks for a snapshot. */
    private static final class Listener extends TaskStackListener {
        @Override
        public void onTaskStackChanged() {
            poke("stack");
        }

        @Override
        public void onTaskRemoved(int taskId) {
            poke("removed " + taskId);
        }

        @Override
        public void onTaskMovedToFront(ActivityManager.RunningTaskInfo info) {
            poke("front " + info.taskId);
        }

        @Override
        public void onTaskMovedToBack(ActivityManager.RunningTaskInfo info) {
            poke("back " + info.taskId);
        }

        @Override
        public void onTaskDisplayChanged(int taskId, int displayId) {
            poke("display " + taskId + " " + displayId);
        }

        @Override
        public void onTaskFocusChanged(int taskId, boolean focused) {
            poke("focus " + taskId + " " + focused);
        }

        @Override
        public void onTaskCreated(int taskId, ComponentName name) {
            poke("created " + taskId);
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
        if (sdk < 33) {
            line("# unsupported Android " + sdk + " (API 33, Android 13, is needed)");
            System.exit(1);
        }
        Class<?> atmCls = Class.forName("android.app.ActivityTaskManager");
        atm = atmCls.getMethod("getService").invoke(null);
        for (Method m : atm.getClass().getMethods()) {
            if (m.getName().equals("getTasks")
                && (getTasks == null || m.getParameterTypes().length > getTasks.getParameterTypes().length)) {
                getTasks = m;
            }
        }
        if (getTasks == null) {
            line("# unsupported no getTasks");
            System.exit(1);
        }
        Object listener = new Listener();
        Method register = null;
        for (Method m : atm.getClass().getMethods()) {
            if (m.getName().equals("registerTaskStackListener")) {
                register = m;
            }
        }
        if (register == null) {
            line("# unsupported no registerTaskStackListener");
            System.exit(1);
        }
        register.invoke(atm, listener);
        snapshot();
        line("# ready " + sdk);
        // Callbacks come in on binder threads; this thread has nothing to do.
        while (true) {
            Thread.sleep(Long.MAX_VALUE);
        }
    }
}
