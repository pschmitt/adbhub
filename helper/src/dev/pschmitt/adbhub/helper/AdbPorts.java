package dev.pschmitt.adbhub.helper;

import android.content.Context;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.util.Log;
import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.NetworkInterface;
import java.net.Socket;
import java.net.SocketException;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * Finds the ports of this phone's own adbd: Wireless debugging and its pairing service pick a new
 * one each time and announce it with mDNS; {@code adb tcpip} listens on 5555.
 */
final class AdbPorts {
  static final String CONNECT = "_adb-tls-connect._tcp";
  static final String PAIRING = "_adb-tls-pairing._tcp";
  private static final String TAG = "adbhub";
  private static final int CLASSIC = 5555;

  private AdbPorts() {}

  /** Whether something listens on {@code port} of this phone. */
  static boolean open(int port) {
    if (port <= 0) return false;
    try (Socket s = new Socket()) {
      s.connect(new InetSocketAddress("127.0.0.1", port), 1000);
      return true;
    } catch (IOException e) {
      return false;
    }
  }

  /** adbd's port, or 0. Blocks for up to {@code ms}. */
  static int adbd(Context ctx, long ms) throws InterruptedException {
    int port = announced(ctx, CONNECT, null, ms);
    if (port > 0) return port;
    return open(CLASSIC) ? CLASSIC : 0;
  }

  /**
   * The port of this phone's own service of {@code type} (named {@code name}, when given), or 0
   * after {@code ms}. Other devices on the network announce theirs too: only our addresses count.
   */
  static int announced(Context ctx, String type, String name, long ms) throws InterruptedException {
    NsdManager nsd = (NsdManager) ctx.getSystemService(Context.NSD_SERVICE);
    if (nsd == null) return 0;
    BlockingQueue<NsdServiceInfo> found = new ArrayBlockingQueue<>(64);
    NsdManager.DiscoveryListener listener =
        new NsdManager.DiscoveryListener() {
          @Override
          public void onServiceFound(NsdServiceInfo info) {
            if (name == null || name.equals(info.getServiceName())) found.offer(info);
          }

          @Override
          public void onServiceLost(NsdServiceInfo info) {}

          @Override
          public void onDiscoveryStarted(String t) {}

          @Override
          public void onDiscoveryStopped(String t) {}

          @Override
          public void onStartDiscoveryFailed(String t, int error) {
            Log.w(TAG, "mDNS discovery failed: " + error);
          }

          @Override
          public void onStopDiscoveryFailed(String t, int error) {}
        };
    long until = System.nanoTime() + ms * 1000000L;
    nsd.discoverServices(type, NsdManager.PROTOCOL_DNS_SD, listener);
    try {
      while (true) {
        long left = until - System.nanoTime();
        NsdServiceInfo info = left > 0 ? found.poll(left, TimeUnit.NANOSECONDS) : null;
        if (info == null) return 0;
        // One at a time: older Androids refuse parallel resolves.
        int port = resolve(nsd, info);
        if (open(port)) return port;
      }
    } finally {
      try {
        nsd.stopServiceDiscovery(listener);
      } catch (IllegalArgumentException ignored) {
        // It never started.
      }
    }
  }

  private static int resolve(NsdManager nsd, NsdServiceInfo info) throws InterruptedException {
    BlockingQueue<Integer> port = new ArrayBlockingQueue<>(1);
    nsd.resolveService(
        info,
        new NsdManager.ResolveListener() {
          @Override
          public void onServiceResolved(NsdServiceInfo r) {
            port.offer(ours(r.getHost()) ? r.getPort() : 0);
          }

          @Override
          public void onResolveFailed(NsdServiceInfo i, int error) {
            port.offer(0);
          }
        });
    Integer p = port.poll(5, TimeUnit.SECONDS);
    return p == null ? 0 : p;
  }

  private static boolean ours(InetAddress address) {
    try {
      return address != null && NetworkInterface.getByInetAddress(address) != null;
    } catch (SocketException e) {
      return false;
    }
  }
}
