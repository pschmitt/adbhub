package android.app;

/**
 * Compile-time stand-in for the framework's hidden android.app.TaskStackListener
 * (an ITaskStackListener.Stub with no-op methods). It is NOT part of the dex
 * (nix/vibwatch.nix only dexes dev/adbhub): at run time the framework's class is
 * found first, and TaskWatch's listener extends that one. Only the methods
 * TaskWatch overrides are declared; a method the running Android lacks is simply
 * never called.
 */
public abstract class TaskStackListener extends android.os.Binder implements android.os.IInterface {
    public android.os.IBinder asBinder() {
        return this;
    }

    public void onTaskStackChanged() {}

    public void onTaskRemoved(int taskId) {}

    public void onTaskMovedToFront(ActivityManager.RunningTaskInfo taskInfo) {}

    public void onTaskMovedToBack(ActivityManager.RunningTaskInfo taskInfo) {}

    public void onTaskDisplayChanged(int taskId, int newDisplayId) {}

    public void onTaskFocusChanged(int taskId, boolean focused) {}

    public void onTaskCreated(int taskId, android.content.ComponentName componentName) {}

    public void onTaskDescriptionChanged(ActivityManager.RunningTaskInfo taskInfo) {}
}
