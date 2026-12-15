package dev.pschmitt.adbhub.helper;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.os.Bundle;
import android.provider.Settings;
import android.view.Gravity;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/** Status screen: whether notification access is granted, and a shortcut to grant it. */
public final class MainActivity extends Activity {
  private TextView status;

  @Override
  protected void onCreate(Bundle state) {
    super.onCreate(state);
    float d = getResources().getDisplayMetrics().density;
    int pad = (int) (24 * d);
    LinearLayout root = new LinearLayout(this);
    root.setOrientation(LinearLayout.VERTICAL);
    root.setGravity(Gravity.CENTER_HORIZONTAL);
    root.setPadding(pad, pad * 2, pad, pad);

    TextView title = new TextView(this);
    title.setText("adbhub helper");
    title.setTextSize(24);
    root.addView(title);

    TextView version = new TextView(this);
    version.setText("Version " + versionName());
    version.setPadding(0, (int) (4 * d), 0, pad);
    root.addView(version);

    status = new TextView(this);
    status.setTextSize(16);
    status.setPadding(0, 0, 0, pad);
    root.addView(status);

    Button open = new Button(this);
    open.setText("Notification access settings");
    open.setOnClickListener(
        v -> startActivity(new Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)));
    root.addView(open);

    setContentView(root);
  }

  @Override
  protected void onResume() {
    super.onResume();
    status.setText(
        listenerEnabled()
            ? "Notification access: granted"
            : "Notification access: not granted. adbhub grants it over adb, or enable it below.");
  }

  private boolean listenerEnabled() {
    String enabled = Settings.Secure.getString(getContentResolver(), "enabled_notification_listeners");
    if (enabled == null) return false;
    String ours = new ComponentName(this, Listener.class).flattenToString();
    for (String c : enabled.split(":")) {
      if (c.equals(ours)) return true;
    }
    return false;
  }

  private String versionName() {
    try {
      PackageInfo pi = getPackageManager().getPackageInfo(getPackageName(), 0);
      return pi.versionName;
    } catch (Exception e) {
      return "?";
    }
  }
}
