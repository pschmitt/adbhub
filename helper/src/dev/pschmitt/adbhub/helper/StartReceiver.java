package dev.pschmitt.adbhub.helper;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Reconnects to the hub after a reboot and after an update of the app. */
public final class StartReceiver extends BroadcastReceiver {
  @Override
  public void onReceive(Context ctx, Intent intent) {
    String action = intent.getAction();
    if (Intent.ACTION_BOOT_COMPLETED.equals(action) || Intent.ACTION_MY_PACKAGE_REPLACED.equals(action)) {
      RelayService.start(ctx);
    }
  }
}
