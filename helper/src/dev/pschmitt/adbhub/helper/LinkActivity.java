package dev.pschmitt.adbhub.helper;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

/**
 * Takes a join link (adbhub://join) and hands it to {@link MainActivity} in memory. Android starts an
 * activity again with the intent that first opened it, for example after an update of the app; this way
 * that is never an old join link.
 */
public final class LinkActivity extends Activity {
  /** The link to ask about when the app is shown next. Main thread only. */
  static Uri pending;

  @Override
  protected void onCreate(Bundle state) {
    super.onCreate(state);
    Uri link = getIntent().getData();
    if (state == null && link != null && "adbhub".equals(link.getScheme())) pending = link;
    startActivity(new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
    finish();
  }
}
