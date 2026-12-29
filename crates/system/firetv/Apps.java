import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.Drawable;
import android.os.Build;
import android.os.Looper;
import android.util.Base64;
import java.io.ByteArrayOutputStream;

/** Prints the apps of a TV: their component and name, or the icon of the one given. */
public final class Apps {
    /// As wide as a tile of the box.
    private static final int SIDE = 220;

    public static void main(String[] args) throws Exception {
        Looper.prepareMainLooper();
        Class<?> thread = Class.forName("android.app.ActivityThread");
        Object main = thread.getMethod("systemMain").invoke(null);
        Context context = (Context) thread.getMethod("getSystemContext").invoke(main);
        PackageManager apps = context.getPackageManager();
        if (args.length == 1) {
            Bitmap picture = picture(icon(apps, ComponentName.unflattenFromString(args[0])));
            ByteArrayOutputStream png = new ByteArrayOutputStream();
            picture.compress(Bitmap.CompressFormat.PNG, 100, png);
            System.out.println(Base64.encodeToString(png.toByteArray(), Base64.NO_WRAP));
        } else {
            Intent home = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LEANBACK_LAUNCHER);
            for (ResolveInfo app : apps.queryIntentActivities(home, 0)) {
                ActivityInfo a = app.activityInfo;
                // What Android checks when the box opens it, under the same user as this program.
                if (a.exported && (a.permission == null || context.checkSelfPermission(a.permission) == PackageManager.PERMISSION_GRANTED)) {
                    System.out.println(new ComponentName(a.packageName, a.name).flattenToShortString() + "\t" + app.loadLabel(apps));
                }
            }
        }
        System.exit(0);
    }

    /// The sharpest one it has.
    private static Drawable icon(PackageManager apps, ComponentName app) throws Exception {
        try {
            int id = apps.getActivityInfo(app, 0).getIconResource();
            return apps.getResourcesForApplication(app.getPackageName()).getDrawableForDensity(id, 640, null);
        } catch (Exception e) {
            return apps.getActivityIcon(app);
        }
    }

    private static Bitmap picture(Drawable icon) {
        // Its two layers, without the round shape the TV cuts in them: a quarter of each side is spare.
        if (Build.VERSION.SDK_INT >= 26 && icon instanceof AdaptiveIconDrawable) {
            Bitmap picture = Bitmap.createBitmap(SIDE, SIDE, Bitmap.Config.ARGB_8888);
            // As Android does under a layer that lets it through.
            picture.eraseColor(Color.BLACK);
            AdaptiveIconDrawable layers = (AdaptiveIconDrawable) icon;
            for (Drawable layer : new Drawable[] {layers.getBackground(), layers.getForeground()}) {
                if (layer != null) {
                    layer.setBounds(-SIDE / 4, -SIDE / 4, SIDE + SIDE / 4, SIDE + SIDE / 4);
                    layer.draw(new Canvas(picture));
                }
            }
            return picture;
        }
        int w = Math.max(icon.getIntrinsicWidth(), 1);
        int h = Math.max(icon.getIntrinsicHeight(), 1);
        int longest = Math.max(w, h);
        w = Math.max(w * SIDE / longest, 1);
        h = Math.max(h * SIDE / longest, 1);
        Bitmap picture = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
        icon.setBounds(0, 0, w, h);
        icon.draw(new Canvas(picture));
        return picture;
    }
}
