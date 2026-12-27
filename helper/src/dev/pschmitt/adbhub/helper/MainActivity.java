package dev.pschmitt.adbhub.helper;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * Status screen: notification access, whether adbhub is connected, build info
 * and links. Built in code (no AndroidX), styled like the adbhub web UI.
 */
public final class MainActivity extends Activity {
  private static final int ASK_TO_PAIR = 1;
  private static final int ASK_AFTER_JOIN = 2;
  private static final String REPO = "https://github.com/pschmitt/adbhub";
  private static final long REFRESH_MS = 3000;

  private static final int BG = 0xFF0F172A;
  private static final int SURFACE = 0xFF111827;
  private static final int BORDER = 0xFF1F2A44;
  private static final int TEXT = 0xFFE2E8F0;
  private static final int MUTED = 0xFF94A3B8;
  private static final int ACCENT = 0xFF60A5FA;
  private static final int GREEN = 0xFF34D399;
  private static final int AMBER = 0xFFFBBF24;

  private final Handler handler = new Handler(Looper.getMainLooper());
  private final Runnable refresh = this::refreshTick;
  private float density;

  private StatusCard joined;
  private StatusCard adb;
  private View leave;
  /** Set while joining or leaving, and to what went wrong. */
  private String joining;
  private String joinError;

  private StatusCard access;
  private StatusCard hub;
  private StatusCard shizuku;
  /** Set while a Shizuku command runs, and to its error when it failed. */
  private boolean granting;
  private String grantError;

  @Override
  protected void onCreate(Bundle state) {
    super.onCreate(state);
    density = getResources().getDisplayMetrics().density;
    getWindow().setStatusBarColor(BG);
    getWindow().setNavigationBarColor(BG);

    LinearLayout col = new LinearLayout(this);
    col.setOrientation(LinearLayout.VERTICAL);
    col.setPadding(dp(20), dp(36), dp(20), dp(24));

    col.addView(header());

    joined = new StatusCard("Your hub");
    col.addView(joined.root, cardParams(dp(28)));
    adb = new StatusCard("Remote control");
    col.addView(adb.root, cardParams(dp(12)));

    access = new StatusCard("Notification access");
    col.addView(access.root, cardParams(dp(12)));
    hub = new StatusCard("Notifications");
    col.addView(hub.root, cardParams(dp(12)));
    shizuku = new StatusCard("Shizuku");
    col.addView(shizuku.root, cardParams(dp(12)));

    col.addView(sectionLabel("About"), cardParams(dp(28)));
    col.addView(infoCard(), cardParams(dp(8)));

    col.addView(sectionLabel("Links"), cardParams(dp(28)));
    col.addView(linkButton("GitHub repository", "pschmitt/adbhub", REPO, true), cardParams(dp(8)));
    col.addView(
        linkButton("Documentation", "Notifications and app list", REPO + "/blob/main/docs/notifications.md", false),
        cardParams(dp(10)));
    col.addView(linkButton("Report an issue", "Bugs and ideas", REPO + "/issues", false), cardParams(dp(10)));

    leave = plainButton("Leave the hub", v -> confirmLeave());
    col.addView(leave, cardParams(dp(28)));

    TextView footer = text("GPL-3.0  ·  made for adbhub", 12, MUTED, Typeface.NORMAL);
    footer.setGravity(Gravity.CENTER);
    footer.setPadding(0, dp(32), 0, 0);
    col.addView(footer);

    ScrollView scroll = new ScrollView(this);
    scroll.setBackgroundColor(BG);
    scroll.setFillViewport(true);
    scroll.addView(col);
    setContentView(scroll);
    if (state == null) handleLink(getIntent());
  }

  @Override
  protected void onNewIntent(Intent intent) {
    super.onNewIntent(intent);
    handleLink(intent);
  }

  @Override
  protected void onResume() {
    super.onResume();
    if (RelayService.link == RelayService.Link.OFF) RelayService.start(this);
    refreshTick();
  }

  @Override
  protected void onPause() {
    handler.removeCallbacks(refresh);
    super.onPause();
  }

  private void refreshTick() {
    showHub();
    boolean granted = listenerEnabled();
    Shell.State shell = Shell.state(this);
    if (granted) {
      grantError = null;
      access.set(GREEN, "Granted", "adbhub can read and mirror notifications", null, null);
    } else if (granting) {
      access.set(ACCENT, "Granting\u2026", "Through Shizuku", null, null);
    } else if (shell == Shell.State.READY && grantError == null) {
      access.set(AMBER, "Not granted", "Shizuku can grant this now", "Grant", v -> grantWithShizuku());
    } else {
      access.set(
          AMBER,
          "Not granted",
          grantError != null ? "Shizuku failed: " + grantError : "adbhub grants this over adb, or enable it manually",
          "Grant",
          v -> startActivity(new Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)));
    }
    int n = Listener.clientCount;
    if (!granted) {
      hub.set(MUTED, "Inactive", "Needs notification access first", null, null);
    } else if (n > 0) {
      hub.set(GREEN, "Connected to adbhub", "Forwarding notifications to your hub", null, null);
    } else if (Listener.serving) {
      hub.set(ACCENT, "Waiting for adbhub", "Listening on the notification socket", null, null);
    } else {
      hub.set(AMBER, "Service starting", "The listener has not bound yet", null, null);
    }
    showShizuku(shell);
    handler.removeCallbacks(refresh);
    handler.postDelayed(refresh, REFRESH_MS);
  }

  // --- hub -------------------------------------------------------------------------------

  private void showHub() {
    Hub h = Hub.load(this);
    leave.setVisibility(h == null ? View.GONE : View.VISIBLE);
    adb.root.setVisibility(h == null ? View.GONE : View.VISIBLE);
    if (joining != null) {
      joined.set(ACCENT, joining, "", null, null);
      return;
    }
    if (RelayService.link != RelayService.Link.CONNECTED && Hub.networkBlocked(this)) {
      joined.set(
          AMBER,
          h == null ? "Not joined" : h.host(),
          "Android blocks this app's network access. Allow it in the app's data usage settings.",
          "Open",
          v -> openAppInfo());
      if (h != null) adb.set(MUTED, "Waiting", "Needs the connection to the hub", null, null);
      return;
    }
    if (h == null) {
      String why = joinError != null ? joinError : RelayService.error;
      joined.set(
          why == null ? MUTED : AMBER,
          "Not joined",
          why != null ? why : "Reach this phone from your hub, from any network",
          "Join",
          v -> askHub());
      return;
    }
    boolean up = RelayService.link == RelayService.Link.CONNECTED;
    if (up) {
      joined.set(GREEN, h.host(), "Connected", null, null);
    } else {
      String why = RelayService.error;
      joined.set(AMBER, h.host(), why == null ? "Connecting" : "Not connected: " + why, null, null);
    }
    String state = RelayService.adb;
    String doing = RelayService.pairing;
    if (!up) {
      adb.set(MUTED, "Waiting", "Needs the connection to the hub", null, null);
    } else if (state.equals("device")) {
      adb.set(GREEN, "Ready", "Your hub can control this phone", null, null);
    } else if (RelayService.pairingBusy) {
      adb.set(ACCENT, "Pairing", doing == null ? "" : doing, null, null);
    } else if (state.isEmpty()) {
      adb.set(ACCENT, "Checking", "Looking for adb on this phone", null, null);
    } else if (state.equals("unauthorized")) {
      adb.set(AMBER, "Confirm on this phone", "Allow debugging in the dialog Android shows", null, null);
    } else {
      String hint =
          Shell.state(this) == Shell.State.READY
              ? "Shizuku can do this now"
              : state.equals("none")
                  ? "Turn on Wireless debugging in the developer options"
                  : "Your hub has to be paired with this phone once";
      adb.set(AMBER, "Set up needed", doing != null ? doing : hint, "Pair", v -> pair());
    }
  }

  private void pair() {
    if (Shell.state(this) != Shell.State.READY) {
      if (!RelayService.canNotify(this)) {
        // The code is typed into a notification.
        requestPermissions(new String[] {"android.permission.POST_NOTIFICATIONS"}, ASK_TO_PAIR);
        return;
      }
      Intent dev = new Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS);
      // Scrolls to the entry where the Settings app supports it.
      Bundle args = new Bundle();
      args.putString(":settings:fragment_args_key", "toggle_adb_wireless");
      dev.putExtra(":settings:fragment_args_key", "toggle_adb_wireless");
      dev.putExtra(":settings:show_fragment_args", args);
      try {
        startActivity(dev);
      } catch (ActivityNotFoundException e) {
        joinError = "This phone has no developer options screen";
      }
    }
    RelayService.pair(this);
    refreshTick();
  }

  @Override
  public void onRequestPermissionsResult(int request, String[] names, int[] results) {
    if (request == ASK_TO_PAIR && RelayService.canNotify(this)) pair();
  }

  /** adbhub://join?hub=https://...&code=... */
  private void handleLink(Intent intent) {
    Uri link = intent == null ? null : intent.getData();
    if (link == null || !"adbhub".equals(link.getScheme())) return;
    setIntent(new Intent(this, MainActivity.class));
    String url = Hub.normalize(link.getQueryParameter("hub"));
    String code = link.getQueryParameter("code");
    if (url == null || code == null) {
      joinError = "That join link is not valid";
      return;
    }
    confirmJoin(url, code);
  }

  private void askHub() {
    EditText address = field("Hub, for example adb.example.com", InputType.TYPE_TEXT_VARIATION_URI);
    EditText code = field("Join code (empty: sign in)", InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS);
    LinearLayout form = new LinearLayout(this);
    form.setOrientation(LinearLayout.VERTICAL);
    form.setPadding(dp(22), dp(8), dp(22), 0);
    form.addView(address);
    form.addView(code);
    dialog()
        .setTitle("Join a hub")
        .setMessage("Scan the QR code of your hub with the camera app, or type its address.")
        .setView(form)
        .setNegativeButton("Cancel", null)
        .setPositiveButton(
            "Next",
            (d, w) -> {
              String url = Hub.normalize(address.getText().toString());
              String typed = code.getText().toString().trim();
              if (url == null) {
                joinError = "That is not an https address";
                refreshTick();
              } else if (typed.isEmpty()) {
                // Signs in there (password, passkey), then comes back with a code.
                open(url + "/join/start");
              } else {
                confirmJoin(url, typed);
              }
            })
        .show();
  }

  private void confirmJoin(String url, String code) {
    Hub old = Hub.load(this);
    String host = Uri.parse(url).getAuthority();
    dialog()
        .setTitle("Join " + host + "?")
        .setMessage(
            "Everyone who can use this hub gets full control of this phone: its screen, files, apps and a shell,"
                + " from anywhere.\n\nOnly join a hub you trust. You can leave at any time."
                + (old == null ? "" : "\n\nThis replaces " + old.host() + "."))
        .setNegativeButton("Cancel", null)
        .setPositiveButton("Join", (d, w) -> join(url, code))
        .show();
  }

  private void join(String url, String code) {
    joining = "Joining\u2026";
    joinError = null;
    refreshTick();
    inBackground(
        () -> {
          Hub old = Hub.load(this);
          Hub.join(this, url, code);
          if (old != null) {
            try {
              old.leave();
            } catch (java.io.IOException ignored) {
              // It may be gone; its list still shows the phone.
            }
          }
        },
        () -> {
          stopService(new Intent(this, RelayService.class));
          RelayService.error = null;
          RelayService.start(this);
          if (!RelayService.canNotify(this)) {
            requestPermissions(new String[] {"android.permission.POST_NOTIFICATIONS"}, ASK_AFTER_JOIN);
          }
        });
  }

  private void confirmLeave() {
    Hub h = Hub.load(this);
    if (h == null) return;
    dialog()
        .setTitle("Leave " + h.host() + "?")
        .setMessage("The hub can no longer reach this phone through this app. To come back you need a new code.")
        .setNegativeButton("Cancel", null)
        .setPositiveButton(
            "Leave",
            (d, w) -> {
              joining = "Leaving\u2026";
              refreshTick();
              stopService(new Intent(this, RelayService.class));
              inBackground(
                  () -> {
                    // Leaving works without the hub too; it then still lists the phone.
                    Hub.forget(this);
                    try {
                      h.leave();
                    } catch (java.io.IOException e) {
                      throw new java.io.IOException("Left, but the hub was not told: " + e.getMessage());
                    }
                  },
                  () -> {});
            })
        .show();
  }

  private interface Work {
    void run() throws java.io.IOException;
  }

  private void inBackground(Work work, Runnable done) {
    new Thread(
            () -> {
              String failed = null;
              try {
                work.run();
              } catch (java.io.IOException | RuntimeException e) {
                failed = e.getMessage() == null ? e.toString() : e.getMessage();
              }
              String problem = failed;
              handler.post(
                  () -> {
                    joining = null;
                    joinError = problem;
                    if (problem == null) done.run();
                    refreshTick();
                  });
            },
            "join")
        .start();
  }

  private AlertDialog.Builder dialog() {
    return new AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert);
  }

  private EditText field(String hint, int variation) {
    EditText e = new EditText(this);
    e.setHint(hint);
    e.setSingleLine(true);
    e.setInputType(InputType.TYPE_CLASS_TEXT | variation);
    return e;
  }

  private View plainButton(String label, View.OnClickListener click) {
    TextView t = text(label, 14, TEXT, Typeface.BOLD);
    t.setGravity(Gravity.CENTER);
    t.setPadding(dp(18), dp(14), dp(18), dp(14));
    t.setBackground(
        new RippleDrawable(
            ColorStateList.valueOf(0x3360A5FA),
            rounded(SURFACE, 16, BORDER),
            rounded(Color.WHITE, 16, Color.TRANSPARENT)));
    t.setOnClickListener(click);
    return t;
  }

  private void showShizuku(Shell.State state) {
    shizuku.root.setVisibility(state == Shell.State.MISSING ? View.GONE : View.VISIBLE);
    switch (state) {
      case READY:
        shizuku.set(GREEN, "Allowed", "The helper can set itself up without adb", null, null);
        break;
      case NOT_ALLOWED:
        shizuku.set(
            ACCENT, "Available", "Lets the helper set itself up without adb", "Allow", v -> Shell.requestPermission());
        break;
      case DENIED:
        shizuku.set(MUTED, "Not allowed", "Allow adbhub helper in the Shizuku app", "Open", v -> Shell.openApp(this));
        break;
      case STOPPED:
        shizuku.set(MUTED, "Not running", "Start it in the Shizuku app to use it here", "Open", v -> Shell.openApp(this));
        break;
      default:
        break;
    }
  }

  private void grantWithShizuku() {
    granting = true;
    refreshTick();
    String listener = new ComponentName(this, Listener.class).flattenToString();
    Shell.run(
        this,
        (exit, out) -> {
          // The command prints nothing on success.
          String err = out == null ? "" : out.trim();
          grantError = exit == 0 && err.isEmpty() ? null : (err.isEmpty() ? "exit code " + exit : err);
          // Android writes the setting shortly after the command returns.
          handler.postDelayed(
              () -> {
                granting = false;
                refreshTick();
              },
              grantError == null ? 1000 : 0);
        },
        "cmd",
        "notification",
        "allow_listener",
        listener);
  }

  // --- building blocks -----------------------------------------------------------------

  private View header() {
    LinearLayout box = new LinearLayout(this);
    box.setOrientation(LinearLayout.VERTICAL);
    box.setGravity(Gravity.CENTER_HORIZONTAL);

    FrameLayout tile = new FrameLayout(this);
    tile.setBackground(rounded(SURFACE, 28, BORDER));
    tile.setElevation(dp(6));
    ImageView logo = new ImageView(this);
    logo.setImageResource(getResources().getIdentifier("ic_launcher_foreground", "drawable", getPackageName()));
    tile.addView(logo, new FrameLayout.LayoutParams(dp(104), dp(104), Gravity.CENTER));
    box.addView(tile, new LinearLayout.LayoutParams(dp(96), dp(96)));

    TextView title = text("adbhub helper", 28, TEXT, Typeface.BOLD);
    title.setTypeface(Typeface.create("sans-serif-black", Typeface.NORMAL));
    title.setGravity(Gravity.CENTER);
    title.setPadding(0, dp(18), 0, 0);
    box.addView(title, cardParams(0));

    TextView sub =
        text("Companion for adbhub: forwards notifications and app icons to your hub.", 14, MUTED, Typeface.NORMAL);
    sub.setGravity(Gravity.CENTER);
    sub.setLineSpacing(0, 1.15f);
    sub.setPadding(dp(12), dp(6), dp(12), 0);
    box.addView(sub, cardParams(0));
    return box;
  }

  private TextView sectionLabel(String s) {
    TextView t = text(s.toUpperCase(), 11, MUTED, Typeface.BOLD);
    t.setLetterSpacing(0.12f);
    t.setPadding(dp(4), 0, 0, 0);
    return t;
  }

  private View infoCard() {
    LinearLayout card = new LinearLayout(this);
    card.setOrientation(LinearLayout.VERTICAL);
    card.setBackground(rounded(SURFACE, 16, BORDER));
    card.setPadding(dp(16), dp(6), dp(16), dp(6));
    String version = "?";
    try {
      android.content.pm.PackageInfo pi = getPackageManager().getPackageInfo(getPackageName(), 0);
      version = pi.versionName + " (" + pi.versionCode + ")";
    } catch (Exception ignored) {
    }
    card.addView(infoRow("Version", version));
    card.addView(infoRow("Package", getPackageName()));
    card.addView(infoRow("Android", Build.VERSION.RELEASE + " (API " + Build.VERSION.SDK_INT + ")"));
    card.addView(infoRow("Device", Build.MANUFACTURER + " " + Build.MODEL));
    return card;
  }

  private View infoRow(String key, String value) {
    LinearLayout row = new LinearLayout(this);
    row.setOrientation(LinearLayout.HORIZONTAL);
    row.setPadding(0, dp(9), 0, dp(9));
    TextView k = text(key, 13, MUTED, Typeface.NORMAL);
    row.addView(k, new LinearLayout.LayoutParams(dp(78), ViewGroup.LayoutParams.WRAP_CONTENT));
    TextView v = text(value, 13, TEXT, Typeface.NORMAL);
    v.setTextIsSelectable(true);
    row.addView(v, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
    return row;
  }

  private View linkButton(String title, String subtitle, String url, boolean primary) {
    LinearLayout row = new LinearLayout(this);
    row.setOrientation(LinearLayout.HORIZONTAL);
    row.setGravity(Gravity.CENTER_VERTICAL);
    row.setPadding(dp(18), dp(14), dp(18), dp(14));
    int stroke = primary ? ACCENT : BORDER;
    GradientDrawable base = rounded(primary ? 0x2260A5FA : SURFACE, 16, stroke);
    GradientDrawable mask = rounded(Color.WHITE, 16, Color.TRANSPARENT);
    row.setBackground(new RippleDrawable(ColorStateList.valueOf(0x3360A5FA), base, mask));
    row.setClickable(true);
    row.setOnClickListener(v -> open(url));

    LinearLayout labels = new LinearLayout(this);
    labels.setOrientation(LinearLayout.VERTICAL);
    labels.addView(text(title, 15, primary ? ACCENT : TEXT, Typeface.BOLD));
    labels.addView(text(subtitle, 12, MUTED, Typeface.NORMAL));
    row.addView(labels, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
    row.addView(text("↗", 18, primary ? ACCENT : MUTED, Typeface.BOLD));
    return row;
  }

  /** A card with a coloured status dot, a headline and a detail line, and an optional action. */
  private final class StatusCard {
    final LinearLayout root = new LinearLayout(MainActivity.this);
    final View dot = new View(MainActivity.this);
    final TextView label;
    final TextView headline;
    final TextView detail;
    final TextView action;

    StatusCard(String name) {
      root.setOrientation(LinearLayout.HORIZONTAL);
      root.setGravity(Gravity.CENTER_VERTICAL);
      root.setPadding(dp(18), dp(16), dp(14), dp(16));
      root.setBackground(rounded(SURFACE, 16, BORDER));
      root.addView(dot, new LinearLayout.LayoutParams(dp(12), dp(12)));

      LinearLayout labels = new LinearLayout(MainActivity.this);
      labels.setOrientation(LinearLayout.VERTICAL);
      labels.setPadding(dp(14), 0, dp(8), 0);
      label = text(name.toUpperCase(), 10, MUTED, Typeface.BOLD);
      label.setLetterSpacing(0.12f);
      headline = text("", 17, TEXT, Typeface.BOLD);
      detail = text("", 12, MUTED, Typeface.NORMAL);
      labels.addView(label);
      labels.addView(headline);
      labels.addView(detail);
      root.addView(labels, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));

      action = text("", 13, BG, Typeface.BOLD);
      action.setGravity(Gravity.CENTER);
      action.setPadding(dp(16), dp(8), dp(16), dp(8));
      root.addView(action);
    }

    void set(int color, String head, String sub, String actionLabel, View.OnClickListener click) {
      GradientDrawable d = new GradientDrawable();
      d.setShape(GradientDrawable.OVAL);
      d.setColor(color);
      dot.setBackground(d);
      headline.setText(head);
      detail.setText(sub);
      root.setBackground(rounded(SURFACE, 16, withAlpha(color, color == MUTED ? 0x00 : 0x55), BORDER));
      if (actionLabel == null) {
        action.setVisibility(View.GONE);
        return;
      }
      action.setVisibility(View.VISIBLE);
      action.setText(actionLabel);
      GradientDrawable base = rounded(color, 20, Color.TRANSPARENT);
      GradientDrawable mask = rounded(Color.WHITE, 20, Color.TRANSPARENT);
      action.setBackground(new RippleDrawable(ColorStateList.valueOf(0x44000000), base, mask));
      action.setOnClickListener(click);
    }
  }

  // --- helpers -------------------------------------------------------------------------

  private void openAppInfo() {
    startActivity(
        new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", getPackageName(), null)));
  }

  private void open(String url) {
    try {
      startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
    } catch (ActivityNotFoundException ignored) {
    }
  }

  private TextView text(String s, int sp, int color, int style) {
    TextView t = new TextView(this);
    t.setText(s);
    t.setTextSize(sp);
    t.setTextColor(color);
    t.setTypeface(Typeface.create("sans-serif", style));
    return t;
  }

  private GradientDrawable rounded(int fill, int radiusDp, int stroke) {
    GradientDrawable d = new GradientDrawable();
    d.setColor(fill);
    d.setCornerRadius(dp(radiusDp));
    d.setStroke(dp(1), stroke);
    return d;
  }

  /** Like {@link #rounded(int, int, int)} with a tinted stroke over the base border. */
  private GradientDrawable rounded(int fill, int radiusDp, int tint, int fallback) {
    return rounded(fill, radiusDp, (tint >>> 24) == 0 ? fallback : tint);
  }

  private static int withAlpha(int color, int alpha) {
    return (alpha << 24) | (color & 0x00FFFFFF);
  }

  private LinearLayout.LayoutParams cardParams(int topMargin) {
    LinearLayout.LayoutParams p =
        new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
    p.topMargin = topMargin;
    return p;
  }

  private int dp(int v) {
    return Math.round(v * density);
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
}
