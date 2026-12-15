package dev.pschmitt.adbhub.helper;

import android.content.Context;

/**
 * Run with app_process (CLASSPATH=scrcpy-server.jar:apk) as the shell user.
 * Labels work there, icons only on rooted devices; the {@link Listener}
 * service serves the same list with icons on any device.
 */
public final class Apps {
  public static void main(String[] args) throws Exception {
    android.os.Looper.prepareMainLooper();
    Class.forName("com.genymobile.scrcpy.Workarounds").getMethod("apply").invoke(null);
    Context ctx = (Context) Class.forName("com.genymobile.scrcpy.FakeContext").getMethod("get").invoke(null);
    int size = args.length > 0 ? Integer.parseInt(args[0]) : 192;
    AppList.write(ctx, size, System.out);
    System.out.flush();
  }
}
