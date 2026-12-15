package dev.pschmitt.scrapps.helper;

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
import java.util.List;
import org.json.JSONObject;

public final class Apps {
  public static void main(String[] args) throws Exception {
    android.os.Looper.prepareMainLooper();
    Class.forName("com.genymobile.scrcpy.Workarounds").getMethod("apply").invoke(null);
    Context ctx = (Context) Class.forName("com.genymobile.scrcpy.FakeContext").getMethod("get").invoke(null);
    PackageManager pm = ctx.getPackageManager();
    int size = args.length > 0 ? Integer.parseInt(args[0]) : 192;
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
        o.put("icon", Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP));
      } catch (Throwable t) {
        o.put("iconError", String.valueOf(t));
      }
      System.out.println(o);
    }
  }
}
