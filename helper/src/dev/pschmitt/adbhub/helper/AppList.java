package dev.pschmitt.adbhub.helper;

import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.Drawable;
import android.util.Base64;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.List;
import org.json.JSONObject;

/**
 * Writes the launchable apps as JSON lines ({@code package}, {@code activity},
 * {@code label}, {@code icon} as a base64 PNG, or {@code iconError}). Shared by
 * {@link Apps} (run with app_process) and the {@link Listener} service.
 */
final class AppList {
  private AppList() {}

  static void write(Context ctx, int size, OutputStream out) throws Exception {
    PackageManager pm = ctx.getPackageManager();
    Intent main = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
    List<ResolveInfo> list = pm.queryIntentActivities(main, 0);
    for (ResolveInfo ri : list) {
      JSONObject o = new JSONObject();
      o.put("package", ri.activityInfo.packageName);
      o.put("activity", ri.activityInfo.name);
      o.put("label", String.valueOf(ri.loadLabel(pm)));
      try {
        Drawable d = ri.loadIcon(pm);
        o.put("adaptive", d instanceof AdaptiveIconDrawable);
        o.put("icon", Base64.encodeToString(render(d, size), Base64.NO_WRAP));
      } catch (Throwable t) {
        o.put("iconError", String.valueOf(t));
      }
      line(out, o.toString());
    }
  }

  private static byte[] render(Drawable d, int size) {
    Bitmap b = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
    Canvas c = new Canvas(b);
    if (d instanceof AdaptiveIconDrawable) {
      // full 108dp layers; the receiving launcher applies its own mask
      AdaptiveIconDrawable a = (AdaptiveIconDrawable) d;
      int pad = (int) (size * AdaptiveIconDrawable.getExtraInsetFraction());
      for (Drawable layer : new Drawable[] {a.getBackground(), a.getForeground()}) {
        if (layer == null) continue;
        layer.setBounds(-pad, -pad, size + pad, size + pad);
        layer.draw(c);
      }
    } else {
      d.setBounds(0, 0, size, size);
      d.draw(c);
    }
    ByteArrayOutputStream out = new ByteArrayOutputStream();
    b.compress(Bitmap.CompressFormat.PNG, 100, out);
    return out.toByteArray();
  }

  private static void line(OutputStream out, String s) throws IOException {
    out.write((s + "\n").getBytes(StandardCharsets.UTF_8));
  }
}
