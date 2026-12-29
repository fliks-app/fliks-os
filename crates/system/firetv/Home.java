import android.app.IActivityController;
import android.content.Intent;
import android.os.SystemClock;
import java.io.File;
import java.io.IOException;

/** Keeps the TV from opening its home page and prints a line instead, for as long as the box talks to it. */
public final class Home extends IActivityController.Stub {
    /// The box says something every 3 s: without it, this ends and the button is the TV's again.
    private static final long SILENT = 10_000;
    private static volatile long heard = SystemClock.elapsedRealtime();

    public static void main(String[] args) throws Exception {
        // The shell that would do it goes away with the connection.
        new File(System.getenv("CLASSPATH")).delete();
        Object system = Class.forName("android.app.ActivityManagerNative").getMethod("getDefault").invoke(null);
        system.getClass().getMethod("setActivityController", IActivityController.class, boolean.class).invoke(system, new Home(), false);
        Thread box = new Thread(Home::listen);
        box.setDaemon(true);
        box.start();
        while (box.isAlive() && SystemClock.elapsedRealtime() - heard < SILENT) {
            box.join(1000);
        }
        System.exit(0);
    }

    private static void listen() {
        try {
            while (System.in.read() >= 0) {
                heard = SystemClock.elapsedRealtime();
            }
        } catch (IOException gone) {
            // Ends as if it had said nothing more.
        }
    }

    @Override
    public boolean activityStarting(Intent intent, String app) {
        if (!intent.hasCategory(Intent.CATEGORY_HOME)) {
            return true;
        }
        System.out.println("home");
        return false;
    }

    // The rest as if nobody watched.
    @Override
    public boolean activityResuming(String app) {
        return true;
    }

    @Override
    public boolean appCrashed(String process, int pid, String brief, String full, long at, String trace) {
        return true;
    }

    @Override
    public int appEarlyNotResponding(String process, int pid, String note) {
        return 0;
    }

    @Override
    public int appNotResponding(String process, int pid, String stats) {
        return 0;
    }

    @Override
    public int systemNotResponding(String message) {
        return -1;
    }
}
