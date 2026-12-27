package dev.pschmitt.adbhub.helper;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.NetworkInfo;
import android.os.Build;
import android.provider.Settings;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import org.json.JSONException;
import org.json.JSONObject;

/** The hub this phone joined, and joining or leaving it. The credential is private to the app. */
final class Hub {
  private static final String PREFS = "hub";
  private static final int TIMEOUT_MS = 15000;

  final String url;
  final String token;

  private Hub(String url, String token) {
    this.url = url;
    this.token = token;
  }

  private static SharedPreferences prefs(Context ctx) {
    return ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
  }

  /** Null when this phone has not joined a hub. */
  static Hub load(Context ctx) {
    SharedPreferences p = prefs(ctx);
    String url = p.getString("url", null);
    String token = p.getString("token", null);
    return url == null || token == null ? null : new Hub(url, token);
  }

  static void forget(Context ctx) {
    prefs(ctx).edit().clear().commit();
  }

  /**
   * {@code https://host[:port]} of what the user typed or a link named; null when it is no usable
   * address. Plain http only works for this phone itself (tests).
   */
  static String normalize(String typed) {
    String s = typed == null ? "" : typed.trim();
    if (s.isEmpty()) return null;
    if (!s.contains("://")) s = "https://" + s;
    try {
      URI u = new URI(s);
      String scheme = u.getScheme().toLowerCase(Locale.ROOT);
      String host = u.getHost();
      if (host == null || u.getUserInfo() != null) return null;
      boolean self = host.equals("127.0.0.1") || host.equals("localhost");
      if (!scheme.equals("https") && !(scheme.equals("http") && self)) return null;
      return scheme + "://" + host.toLowerCase(Locale.ROOT) + (u.getPort() > 0 ? ":" + u.getPort() : "");
    } catch (java.net.URISyntaxException e) {
      return null;
    }
  }

  /** The address without {@code https://}. */
  String host() {
    return URI.create(url).getAuthority();
  }

  /** Exchanges a one-time code for this phone's credential and keeps it. Blocks. */
  static Hub join(Context ctx, String url, String code) throws IOException {
    try {
      JSONObject body = new JSONObject();
      body.put("code", code);
      body.put("name", deviceName(ctx));
      body.put("model", Build.MODEL);
      JSONObject res = post(url + "/api/join/redeem", null, body.toString());
      Hub hub = new Hub(url, res.getString("token"));
      if (!prefs(ctx).edit().putString("url", url).putString("token", hub.token).commit()) {
        throw new IOException("cannot store the credential");
      }
      return hub;
    } catch (JSONException e) {
      throw new IOException("this is not an adbhub", e);
    }
  }

  /** Tells the hub to forget this phone. Blocks. */
  void leave() throws IOException {
    try {
      post(url + "/api/join/leave", token, "");
    } catch (JSONException e) {
      throw new IOException(e);
    }
  }

  /**
   * Whether Android keeps this app off a network that is there. Some ROMs block apps that were
   * installed without the internet permission, as this one was before version 7, and leave the
   * block in place when an update adds it. The errors then only say that the host is unknown.
   */
  @SuppressWarnings("deprecation") // The callback API says the same, but only while one listens.
  static boolean networkBlocked(Context ctx) {
    NetworkInfo n = ctx.getSystemService(ConnectivityManager.class).getActiveNetworkInfo();
    return n != null && n.getDetailedState() == NetworkInfo.DetailedState.BLOCKED;
  }

  private static String deviceName(Context ctx) {
    String name = Settings.Global.getString(ctx.getContentResolver(), Settings.Global.DEVICE_NAME);
    return name == null || name.trim().isEmpty() ? Build.MODEL : name;
  }

  private static JSONObject post(String url, String token, String body) throws IOException, JSONException {
    HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
    try {
      c.setConnectTimeout(TIMEOUT_MS);
      c.setReadTimeout(TIMEOUT_MS);
      c.setInstanceFollowRedirects(false);
      c.setRequestMethod("POST");
      c.setRequestProperty("Content-Type", "application/json");
      if (token != null) c.setRequestProperty("Authorization", "Bearer " + token);
      c.setDoOutput(true);
      c.getOutputStream().write(body.getBytes(StandardCharsets.UTF_8));
      int status = c.getResponseCode();
      String text = read(status < 400 ? c.getInputStream() : c.getErrorStream());
      if (status == 200) return new JSONObject(text);
      String error = null;
      try {
        error = new JSONObject(text).optString("error", null);
      } catch (JSONException ignored) {
      }
      throw new IOException(error != null ? error : "the hub answered with status " + status);
    } finally {
      c.disconnect();
    }
  }

  private static String read(InputStream in) throws IOException {
    if (in == null) return "";
    ByteArrayOutputStream out = new ByteArrayOutputStream();
    byte[] buf = new byte[4096];
    for (int n = in.read(buf); n > 0 && out.size() < 65536; n = in.read(buf)) out.write(buf, 0, n);
    return new String(out.toByteArray(), StandardCharsets.UTF_8);
  }
}
