package com.kingbox.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.AudioAttributes;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.MediaPlayer;
import android.media.PlaybackParams;
import android.util.Log;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import org.json.JSONException;
import org.json.JSONObject;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Android media device, audio focus, system controls and notifications.
 * Track selection, mode, seeking policy and end-of-queue decisions are in Rust.
 */
public final class MusicPlaybackService extends Service {
    private static final int ID = 3202;
    private static final String CHANNEL = "kb.playback";
    private static MusicPlaybackService active;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ExecutorService artLoader = Executors.newSingleThreadExecutor();
    private AudioManager audioManager;
    private MediaSession session;
    private MediaPlayer player;
    private final Rate rate = new Rate();

    // A positive setPlaybackParams call on a paused player implicitly starts
    // it. Remember the request, then apply it only after the user resumes.
    static final class Rate {
        private float requested = 1f;
        private float applied = 1f;
        float current() { return applied; }
        void reset(double speed) {
            applied = 1f;
            select(speed);
        }
        void select(double speed) {
            if (!(speed >= .5 && speed <= 2)) throw new IllegalArgumentException("播放倍速超出范围");
            requested = (float) speed;
        }
        void applyWhilePlaying(MediaPlayer device) {
            if (applied == requested || !device.isPlaying()) return;
            try {
                device.setPlaybackParams(new PlaybackParams().setPitch(1f).setSpeed(requested)
                        .setAudioFallbackMode(PlaybackParams.AUDIO_FALLBACK_MODE_FAIL));
                applied = requested;
            } catch (IllegalArgumentException | IllegalStateException unsupported) {
                requested = applied;
                throw unsupported;
            }
        }
    }
    private long epoch;
    private boolean prepared;
    private boolean hasFocus;
    private boolean interrupted;
    private String title = "KingBox";
    private String artist = "";
    private String album = "";
    private Bitmap cover;
    private int lastState = PlaybackState.STATE_NONE;
    private final Runnable timer = () -> { status("close", null); releaseDevice(); stopSelf(); };
    private final Runnable tick = new Runnable() {
        @Override public void run() {
            if (prepared && player.isPlaying()) {
                status("tick", null);
                handler.postDelayed(this, 750);
            }
        }
    };
    private final BroadcastReceiver unplug = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            if (AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(intent.getAction())) pause(false);
        }
    };

    private final AudioManager.OnAudioFocusChangeListener focus = change -> {
        if (KingBox.from(this).coexist()) return;
        switch (change) {
            case AudioManager.AUDIOFOCUS_GAIN:
                if (prepared) {
                    player.setVolume(1f, 1f);
                    if (interrupted) startDevice();
                }
                break;
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK:
                if (prepared) player.setVolume(0.25f, 0.25f);
                break;
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT: pause(true); break;
            case AudioManager.AUDIOFOCUS_LOSS: pause(false); break;
        }
    };

    static void command(Context context, JSONObject request) {
        String op = request.optString("op");
        long serial = request.optLong("epoch");
        try {
            if ("load".equals(op) && active == null) {
                Intent start = new Intent(context, MusicPlaybackService.class).putExtra("load", request.toString());
                if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(start);
                else context.startService(start);
            } else if (active != null) {
                active.control(request);
            } else if (!"stop".equals(op) && !"reset".equals(op) && !"snapshot".equals(op)) {
                throw new IllegalStateException("播放服务已停止，请重新选择曲目");
            }
        } catch (Exception e) {
            KingBox.from(context).device("audioStatus", event(serial, "error", KingBox.message(e)));
        }
    }

    static void focusChanged() {
        if (active != null && active.prepared && active.player.isPlaying()) {
            active.abandon();
            if (!active.requestFocus()) active.pause(false);
        }
    }

    private static JSONObject event(long epoch, String state, String message) {
        try {
            return KingBox.pair("epoch", epoch).put("state", state).put("message", message);
        } catch (JSONException e) { throw new IllegalArgumentException(e); }
    }

    private void status(String state, String msg) {
        JSONObject data = event(epoch, state, msg);
        if (prepared) {
            try {
                data.put("duration", player.getDuration()).put("position", player.getCurrentPosition())
                        .put("rate", rate.current());
            } catch (JSONException e) { throw new IllegalArgumentException(e); }
        }
        KingBox.from(this).device("audioStatus", data);
    }

    @Override public void onCreate() {
        super.onCreate();
        active = this;
        audioManager = getSystemService(AudioManager.class);
        session = new MediaSession(this, "KingBox");
        session.setCallback(new MediaSession.Callback() {
            @Override public void onPlay() { if (prepared && !player.isPlaying()) dispatch("togglePlay"); }
            @Override public void onPause() { if (prepared && player.isPlaying()) dispatch("togglePlay"); }
            @Override public void onSkipToNext() { dispatch("nextTrack"); }
            @Override public void onSkipToPrevious() { dispatch("prevTrack"); }
            @Override public void onStop() { dispatch("stopPlayer"); }
            @Override public void onSeekTo(long ms) {
                if (prepared && player.getDuration() > 0) {
                    try {
                        long pos = Math.max(0L, Math.min(player.getDuration(), ms)) * 1000 / player.getDuration();
                        KingBox.from(MusicPlaybackService.this).device("notification",
                                KingBox.pair("arg", "seek").put("fields", KingBox.pair("pSeek", Long.toString(pos))));
                    } catch (JSONException e) { throw new IllegalArgumentException(e); }
                }
            }
        });
        session.setSessionActivity(openIntent());
        session.setActive(true);
        IntentFilter filter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(unplug, filter, RECEIVER_NOT_EXPORTED);
        else registerReceiver(unplug, filter);
        if (Build.VERSION.SDK_INT >= 26) getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, "音乐播放", NotificationManager.IMPORTANCE_LOW));
    }
    private void dispatch(String name) { KingBox.from(this).device("notification", name); }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null) { stopSelf(startId); return START_NOT_STICKY; }
        if (intent.hasExtra("load")) {
            try {
                control(new JSONObject(intent.getStringExtra("load")));
            } catch (Exception e) { fail(KingBox.message(e)); }
        } else if (intent.getAction() != null && player != null) dispatch(intent.getAction());
        else stopSelf(startId);
        return START_NOT_STICKY;
    }

    private void control(JSONObject args) throws Exception {
        String op = args.getString("op");
        long serial = args.optLong("epoch");
        if ("load".equals(op)) {
            epoch = serial;
            releaseDevice();
            rate.reset(args.optDouble("rate", 1.0));
            title = args.optString("title", "KingBox");
            artist = args.optString("artist");
            album = args.optString("album");
            cover = null;
            notifyState(PlaybackState.STATE_BUFFERING);
            loadCover(serial, args.optString("cover"));
            Uri url = Uri.parse(args.getString("url"));
            if (!"https".equals(url.getScheme())) throw new IOException("播放地址无效");
            player = new MediaPlayer();
            player.setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build());
            player.setOnPreparedListener(mp -> {
                if (mp != player) return;
                prepared = true;
                // Check real duration in Rust before requesting audio focus or
                // starting playback. A stale reply cannot resume a new epoch.
                status("prepared", null);
            });
            player.setOnCompletionListener(mp -> {
                if (mp == player && prepared) {handler.removeCallbacks(tick); status("ended", null);}
            });
            player.setOnErrorListener((mp, what, extra) -> {
                if (mp == player) fail(mediaError(what, extra));
                return true;
            });
            player.setOnSeekCompleteListener(mp -> {
                if (mp == player && prepared) status("tick", null);
            });
            String referer = args.isNull("referer") ? "" : args.getString("referer");
            if (referer.isEmpty()) player.setDataSource(this, url);
            else player.setDataSource(this, url, java.util.Collections.singletonMap(
                    "Referer", KingBox.musicPage(referer).toString()));
            player.prepareAsync();
            return;
        }
        if ("reset".equals(op)) { epoch = serial; releaseDevice(); return; }
        if (!"snapshot".equals(op) && serial != epoch) return;
        switch (op) {
            case "rate":
                rate.select(args.getDouble("rate"));
                if (prepared && player.isPlaying()) {
                    updateRate();
                    notifyState(PlaybackState.STATE_PLAYING);
                }
                break;
            case "pause": pause(false); break;
            case "resume": startDevice(); break;
            case "restart":
                if (prepared) { player.seekTo(0); startDevice(); }
                break;
            case "seek":
                if (prepared) player.seekTo(Math.max(0, Math.min(player.getDuration(), args.getInt("position"))));
                break;
            case "finished": abandon(); notifyState(PlaybackState.STATE_STOPPED); break;
            case "snapshot":
                if (prepared) status(player.isPlaying() ? "playing" : "paused", null);
                break;
            case "stop": releaseDevice(); stopSelf(); break;
            case "timer":
                handler.removeCallbacks(timer);
                long minutes = args.getLong("minutes");
                if (minutes > 0) handler.postDelayed(timer, minutes * 60000L);
                break;
            default: throw new IllegalArgumentException("未知播放控制");
        }
    }
    private boolean requestFocus() {
        if (KingBox.from(this).coexist()) return true;
        if (!hasFocus) hasFocus = audioManager.requestAudioFocus(focus, AudioManager.STREAM_MUSIC,
                AudioManager.AUDIOFOCUS_GAIN) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        return hasFocus;
    }
    private void abandon() {
        if (hasFocus) audioManager.abandonAudioFocus(focus);
        hasFocus = false;
    }
    private void updateRate() {
        try {
            rate.applyWhilePlaying(player);
        } catch (IllegalArgumentException | IllegalStateException unsupported) {
            Log.w("KingBox", "Playback rate rejected by audio device", unsupported);
            status("rateRejected", null);
        }
    }
    private void startDevice() {
        if (!prepared) return;
        if (!requestFocus()) { fail("暂时无法取得音频焦点"); return; }
        interrupted = false;
        try {
            player.setVolume(1, 1);
            player.start();
            updateRate();
            notifyState(PlaybackState.STATE_PLAYING);
            status("playing", null);
            handler.removeCallbacks(tick);
            handler.postDelayed(tick, 750);
        } catch (RuntimeException e) { fail(KingBox.message(e)); }
    }
    private void pause(boolean transientLoss) {
        if (!prepared) return;
        boolean wasPlaying = player.isPlaying();
        interrupted = transientLoss && (wasPlaying || interrupted);
        if (wasPlaying) player.pause();
        if (!transientLoss) abandon();
        handler.removeCallbacks(tick);
        notifyState(PlaybackState.STATE_PAUSED);
        status("paused", null);
    }
    static String mediaError(int what, int extra) {
        if (what == MediaPlayer.MEDIA_ERROR_NOT_VALID_FOR_PROGRESSIVE_PLAYBACK) return "media-format";
        switch (extra) {
            case MediaPlayer.MEDIA_ERROR_IO: return "media-network";
            case MediaPlayer.MEDIA_ERROR_TIMED_OUT: return "media-timeout";
            case MediaPlayer.MEDIA_ERROR_UNSUPPORTED:
            case MediaPlayer.MEDIA_ERROR_MALFORMED:
            case MediaPlayer.MEDIA_ERROR_NOT_VALID_FOR_PROGRESSIVE_PLAYBACK:
                return "media-format";
            default: return "media-unknown";
        }
    }
    private void fail(String message) {
        releaseDevice();
        status("error", message);
        stopSelf();
    }
    private void releaseDevice() {
        handler.removeCallbacks(tick);
        abandon();
        interrupted = false;
        prepared = false;
        cover = null;
        lastState = PlaybackState.STATE_NONE;
        if (player != null) {
            player.release();
            player = null;
        }
    }

    private PendingIntent openIntent() {
        return PendingIntent.getActivity(this, ID, new Intent(this, MainActivity.class),
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }
    private Notification.Action action(int icon, String label, String command) {
        Intent request = new Intent(this, MusicPlaybackService.class).setAction(command);
        return new Notification.Action.Builder(icon, label, PendingIntent.getService(this, ID, request,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE)).build();
    }
    private static boolean trustedCoverHost(String host) {
        if (host == null || host.isEmpty()) return false;
        String[] allowed = {
                "music.126.net", "music.163.com", "music.127.net",
                "qq.com", "gtimg.cn", "gtimg.com",
                "kuwo.cn", "kuwo.com", "kugou.com", "kgimg.com"
        };
        for (String d : allowed) {
            if (d.equals(host) || host.endsWith("." + d)) return true;
        }
        return false;
    }
    private void loadCover(long serial, String rawUrl) {
        if (rawUrl == null || rawUrl.isEmpty()) return;
        Uri uri = Uri.parse(rawUrl);
        if (!"https".equals(uri.getScheme()) || uri.getUserInfo() != null
                || (uri.getPort() != -1 && uri.getPort() != 443)
                || !trustedCoverHost(uri.getHost())) {
            return;
        }
        artLoader.execute(() -> {
            Bitmap loaded = fetchCoverBitmap(uri.toString());
            if (loaded == null) return;
            handler.post(() -> {
                if (serial != epoch || active != this || player == null) {
                    loaded.recycle();
                    return;
                }
                cover = loaded;
                notifyState(lastState != PlaybackState.STATE_NONE ? lastState : PlaybackState.STATE_BUFFERING);
            });
        });
    }
    private static Bitmap fetchCoverBitmap(String urlString) {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(6000);
            conn.setReadTimeout(8000);
            conn.setRequestProperty("User-Agent", "KingBox (Android)");
            if (conn.getResponseCode() != HttpURLConnection.HTTP_OK) return null;
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            int total = 0;
            try (InputStream in = conn.getInputStream()) {
                int n;
                while ((n = in.read(buf)) > 0) {
                    total += n;
                    if (total > 2 * 1024 * 1024) return null;
                    out.write(buf, 0, n);
                }
            }
            byte[] data = out.toByteArray();
            BitmapFactory.Options bounds = new BitmapFactory.Options();
            bounds.inJustDecodeBounds = true;
            BitmapFactory.decodeByteArray(data, 0, data.length, bounds);
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null;
            int sample = 1;
            int maxDim = Math.max(bounds.outWidth, bounds.outHeight);
            while (maxDim / sample > 512) sample *= 2;
            BitmapFactory.Options opts = new BitmapFactory.Options();
            opts.inSampleSize = sample;
            return BitmapFactory.decodeByteArray(data, 0, data.length, opts);
        } catch (Exception e) {
            Log.w("KingBox", "Cover fetch skipped: " + e.getClass().getSimpleName());
            return null;
        } finally {
            if (conn != null) conn.disconnect();
        }
    }
    private void notifyState(int state) {
        lastState = state;
        boolean playing = state == PlaybackState.STATE_PLAYING;
        long duration = prepared ? player.getDuration() : 0;
        long position = prepared ? player.getCurrentPosition() : 0;
        MediaMetadata.Builder meta = new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                .putString(MediaMetadata.METADATA_KEY_ALBUM, album)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, duration);
        if (cover != null) {
            meta.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, cover);
            meta.putBitmap(MediaMetadata.METADATA_KEY_ART, cover);
        }
        session.setMetadata(meta.build());
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE |
                        PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS |
                        PlaybackState.ACTION_SEEK_TO | PlaybackState.ACTION_STOP)
                .setState(state, position, playing ? rate.current() : 0f, SystemClock.elapsedRealtime()).build());
        Notification.Builder b = Build.VERSION.SDK_INT >= 26 ?
                new Notification.Builder(this, CHANNEL).setBadgeIconType(Notification.BADGE_ICON_NONE)
                : new Notification.Builder(this);
        if (cover != null) b.setLargeIcon(cover);
        Notification n = b.setSmallIcon(android.R.drawable.ic_media_play).setContentTitle(title)
                .setContentText(artist).setOnlyAlertOnce(true).setOngoing(playing)
                .setContentIntent(openIntent())
                .addAction(action(android.R.drawable.ic_media_previous, "上一首", "prevTrack"))
                .addAction(action(playing ? android.R.drawable.ic_media_pause : android.R.drawable.ic_media_play,
                        playing ? "暂停" : "播放", "togglePlay"))
                .addAction(action(android.R.drawable.ic_media_next, "下一首", "nextTrack"))
                .addAction(action(android.R.drawable.ic_menu_close_clear_cancel, "停止", "stopPlayer"))
                .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken())
                        .setShowActionsInCompactView(0, 1, 2)).build();
        startForeground(ID, n);
        if (state == PlaybackState.STATE_STOPPED || state == PlaybackState.STATE_PAUSED)
            stopForeground(STOP_FOREGROUND_DETACH);
    }
    @Override public void onDestroy() {
        if (active == this) active = null;
        artLoader.shutdownNow();
        handler.removeCallbacksAndMessages(null);
        releaseDevice();
        session.release();
        unregisterReceiver(unplug);
        getSystemService(NotificationManager.class).cancel(ID);
        super.onDestroy();
    }
    @Override public IBinder onBind(Intent intent) { return null; }
}
