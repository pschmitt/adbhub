package dev.pschmitt.adbhub.helper;

import android.os.Binder;
import android.os.Parcel;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;

/**
 * Runs commands as the shell user (or root). Shizuku starts this class in its
 * own process (a "user service") and hands its binder to our app only, so no
 * other app can reach it. A plain binder protocol instead of AIDL: one call,
 * argv in, exit code and output out.
 */
public final class ShellService extends Binder {
  static final int RUN = FIRST_CALL_TRANSACTION;
  /** Shizuku asks a user service to end itself with this transaction. */
  private static final int DESTROY = 16777115;
  private static final int MAX_OUTPUT = 64 * 1024;

  /** Shizuku creates the service with this constructor. */
  public ShellService() {}

  @Override
  protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
    if (code == DESTROY) {
      System.exit(0);
      return true;
    }
    if (code != RUN) return false;
    String[] argv = data.createStringArray();
    int exit;
    String output;
    try {
      Process p = new ProcessBuilder(argv).redirectErrorStream(true).start();
      p.getOutputStream().close();
      output = read(p.getInputStream());
      exit = p.waitFor();
    } catch (Exception e) {
      exit = -1;
      output = String.valueOf(e.getMessage());
    }
    if (reply != null) {
      reply.writeInt(exit);
      reply.writeString(output);
    }
    return true;
  }

  /** Reads to the end (so the command never blocks), keeping the first {@link #MAX_OUTPUT} bytes. */
  private static String read(InputStream in) throws java.io.IOException {
    ByteArrayOutputStream out = new ByteArrayOutputStream();
    byte[] buf = new byte[4096];
    int n;
    while ((n = in.read(buf)) > 0) {
      out.write(buf, 0, Math.min(n, MAX_OUTPUT - out.size()));
    }
    return new String(out.toByteArray(), StandardCharsets.UTF_8);
  }
}
