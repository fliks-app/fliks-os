package media.fliks.channels;

import android.app.Instrumentation;
import android.database.Cursor;
import android.media.tv.TvContract;
import android.os.Bundle;

/** Prints the channels of a TV: their id, number and name. Android lets an app read them, not the shell. */
public final class Channels extends Instrumentation {
    @Override
    public void onCreate(Bundle asked) {
        start();
    }

    @Override
    public void onStart() {
        String[] columns = {
            TvContract.Channels._ID,
            TvContract.Channels.COLUMN_DISPLAY_NUMBER,
            TvContract.Channels.COLUMN_DISPLAY_NAME,
            TvContract.Channels.COLUMN_SERVICE_TYPE,
            TvContract.Channels.COLUMN_TYPE,
            TvContract.Channels.COLUMN_BROWSABLE,
        };
        StringBuilder told = new StringBuilder("\n");
        try (Cursor all = getContext().getContentResolver().query(TvContract.Channels.CONTENT_URI, columns, null, null, null)) {
            while (all.moveToNext()) {
                // Neither the radios, nor what an app adds, nor what the viewer took off the list.
                boolean seen = TvContract.Channels.SERVICE_TYPE_AUDIO_VIDEO.equals(all.getString(3))
                    && !TvContract.Channels.TYPE_OTHER.equals(all.getString(4))
                    && all.getInt(5) == 1;
                if (seen) {
                    told.append(all.getLong(0)).append('\t').append(word(all.getString(1))).append('\t').append(word(all.getString(2))).append('\n');
                }
            }
        }
        Bundle result = new Bundle();
        result.putString("channels", told.toString());
        finish(0, result);
    }

    private static String word(String text) {
        return text == null ? "" : text.replaceAll("\\s+", " ").trim();
    }
}
