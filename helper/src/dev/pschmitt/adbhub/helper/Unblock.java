package dev.pschmitt.adbhub.helper;

import android.os.IBinder;
import java.lang.reflect.Field;
import java.lang.reflect.Method;

/**
 * Run by the hub with {@code app_process} as the shell user, with an app's uid: lifts the network block
 * some ROMs (LineageOS) put on apps that were installed without the internet permission. No shell
 * command does that. Prints {@code unblocked}, or {@code ok} when there was nothing to lift.
 */
public final class Unblock {
  private Unblock() {}

  public static void main(String[] args) throws Exception {
    int uid = Integer.parseInt(args[0]);
    int block;
    try {
      Field f = Class.forName("android.net.NetworkPolicyManager").getDeclaredField("POLICY_REJECT_ALL");
      f.setAccessible(true);
      block = f.getInt(null);
    } catch (NoSuchFieldException e) {
      // This Android has no such block.
      System.out.println("ok");
      return;
    }
    IBinder binder =
        (IBinder)
            Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class)
                .invoke(null, "netpolicy");
    Object manager =
        Class.forName("android.net.INetworkPolicyManager$Stub")
            .getMethod("asInterface", IBinder.class)
            .invoke(null, binder);
    Class<?> api = Class.forName("android.net.INetworkPolicyManager");
    int policy = (Integer) api.getMethod("getUidPolicy", int.class).invoke(manager, uid);
    if ((policy & block) == 0) {
      System.out.println("ok");
      return;
    }
    Method set = api.getMethod("setUidPolicy", int.class, int.class);
    set.invoke(manager, uid, policy & ~block);
    int now = (Integer) api.getMethod("getUidPolicy", int.class).invoke(manager, uid);
    System.out.println((now & block) == 0 ? "unblocked" : "still blocked");
  }
}
