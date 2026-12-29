package android.app;

import android.content.Intent;
import android.os.Binder;

/** What `Home` needs of Android's own, which the SDK leaves out: only compiled against. */
public interface IActivityController {
    abstract class Stub extends Binder implements IActivityController {}

    boolean activityStarting(Intent intent, String app);
    boolean activityResuming(String app);
    boolean appCrashed(String process, int pid, String brief, String full, long at, String trace);
    int appEarlyNotResponding(String process, int pid, String note);
    int appNotResponding(String process, int pid, String stats);
    int systemNotResponding(String message);
}
