package dev.pschmitt.adbhub.helper;

import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.res.Resources;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Rect;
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
      // The full layers, unmasked: the receiving launcher applies its own
      // mask. Drawn at their native size (108dp at the device's density) and
      // then scaled: layers often size their content in dp (layer-list items
      // with a width), which does not follow smaller bounds and came out
      // small and off-centre.
      AdaptiveIconDrawable a = (AdaptiveIconDrawable) d;
      int full = Math.round(108 * Resources.getSystem().getDisplayMetrics().density);
      Bitmap layers = Bitmap.createBitmap(full, full, Bitmap.Config.ARGB_8888);
      Canvas lc = new Canvas(layers);
      for (Drawable layer : new Drawable[] {a.getBackground(), a.getForeground()}) {
        if (layer == null) continue;
        layer.setBounds(0, 0, full, full);
        layer.draw(lc);
      }
      // The launcher shows the middle 72dp of the 108dp layers.
      int inset = Math.round(full * 18f / 108f);
      Rect src = new Rect(inset, inset, full - inset, full - inset);
      c.drawBitmap(layers, src, new Rect(0, 0, size, size), new Paint(Paint.FILTER_BITMAP_FLAG));
      layers.recycle();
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
