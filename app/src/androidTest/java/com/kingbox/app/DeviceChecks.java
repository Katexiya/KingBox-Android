package com.kingbox.app;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Context;
import android.content.Intent;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaPlayer;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Standalone test APK. Only generates silence, using a unique test name.
 * No accounts, real downloads, microphone, audio focus or system volume writes.
 */
public final class DeviceChecks extends Instrumentation {
    private boolean checkUi, checkCatalog, checkGuest, checkLists, liveLists;
    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        liveLists = args != null && "true".equals(args.getString("douyinListsLive"));
        checkLists = liveLists || (args != null && "true".equals(args.getString("douyinLists")));
        checkGuest = args != null && "true".equals(args.getString("douyinGuest"));
        checkCatalog = args != null && "true".equals(args.getString("catalog"));
        checkUi = checkCatalog || (args != null && "true".equals(args.getString("ui")));
        start();
    }
    @Override public void onStart() {
        Bundle out = new Bundle();
        int code = Activity.RESULT_CANCELED;
        try {
            if (checkLists) {
                out.putString("stream", new DouyinListChecks(this).run(liveLists));
                finish(Activity.RESULT_OK, out);
                return;
            }
            if (checkGuest) {
                new WebChecks(this).checkGuestLogin();
                out.putString("stream", "PASS: Douyin guest home to official SMS option, no account input");
                finish(Activity.RESULT_OK, out);
                return;
            }
            checkPlaybackActions();
            checkStorage();
            if (checkUi) new WebChecks(this).run(checkCatalog);
            out.putString("stream", "PASS: bundled FFmpeg, single-track M4A from video, duplicate MediaStore exports, exact contents, silent playback, six speed presets, paused rate, scoped removal"
                    + (checkUi ? ", WebView navigation, insets, environment, illustrations, forms, filters, theme, dialogs and back" : "")
                    + (checkCatalog ? ", live four-provider search, filtering and selection without playback" : ""));
            code = Activity.RESULT_OK;
        } catch (Exception | AssertionError failure) {
            out.putString("stream", "FAIL: " + Log.getStackTraceString(failure));
        }
        finish(code, out);
    }

    private static void verify(boolean yes, String why) {
        if (!yes) throw new AssertionError(why);
    }
    private static void compare(Context context, File source, Uri stored) throws Exception {
        try (InputStream expected = new FileInputStream(source);
             InputStream actual = context.getContentResolver().openInputStream(stored)) {
            verify(actual != null, "system file inaccessible");
            int next;
            while ((next = expected.read()) >= 0) verify(next == actual.read(), "different contents");
            verify(actual.read() == -1, "extra bytes");
        }
    }
    private static void play(Context context, Uri uri) throws Exception {
        MediaPlayer player = new MediaPlayer();
        CountDownLatch ended = new CountDownLatch(1);
        try {
            player.setDataSource(context, uri);
            player.setVolume(0f, 0f);
            player.setOnCompletionListener(ignored -> ended.countDown());
            player.prepare();
            verify(Math.abs(player.getDuration() - 1200) < 50, "invalid audio duration");
            MusicPlaybackService.Rate rate = new MusicPlaybackService.Rate();
            player.start();
            player.pause();
            rate.select(1.25);
            rate.applyWhilePlaying(player);
            verify(!player.isPlaying(), "changing a paused rate started audio");
            player.start();
            for (double value : new double[] {1.25, 1.5, 2, .5, .75, 1}) {
                rate.select(value);
                rate.applyWhilePlaying(player);
                verify(Math.abs(player.getPlaybackParams().getSpeed() - value) < .001, "device did not change speed");
                verify(Math.abs(player.getPlaybackParams().getPitch() - 1f) < .001, "rate changed pitch");
            }
            verify(ended.await(8, TimeUnit.SECONDS), "playback did not complete");
        } finally { player.release(); }
    }
    private static void ffmpeg(String... args) throws Exception {
        Process p = new ProcessBuilder(args).redirectErrorStream(true).start();
        if (!p.waitFor(12, TimeUnit.SECONDS)) {
            p.destroyForcibly();
            throw new AssertionError("FFmpeg timeout");
        }
        try (InputStream log = p.getInputStream()) {
            byte[] error = new byte[1024];
            int n = log.read(error);
            verify(p.exitValue() == 0 && n <= 0, "FFmpeg exit " + p.exitValue() + " "
                    + new String(error, 0, Math.max(0, n), java.nio.charset.StandardCharsets.UTF_8));
        }
    }
    private static void checkSoundtrack(Context c, Storage storage, File tool) throws Exception {
        String name = "kb-qa-" + UUID.randomUUID();
        File video = new File(storage.staging, name + ".mp4");
        File audio = new File(storage.staging, name + ".m4a");
        verify(!video.exists() && !audio.exists(), "fixture name collision");
        JSONObject receipt = null;
        try {
            ffmpeg(tool.toString(), "-nostdin", "-v", "error", "-n", "-f", "lavfi", "-i",
                    "color=c=blue:s=96x64:r=20", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=mono",
                    "-t", "1.2", "-c:v", "mpeg4", "-c:a", "aac", video.getAbsolutePath());
            ffmpeg(tool.toString(), "-nostdin", "-v", "error", "-n", "-xerror",
                    "-protocol_whitelist", "file,pipe", "-i", video.getAbsolutePath(),
                    "-map", "0:a:0", "-vn", "-sn", "-dn", "-map_chapters", "-1",
                    "-c:a", "copy", "-f", "ipod", audio.getAbsolutePath());
            receipt = storage.publish(new JSONObject().put("path", audio.getPath())
                    .put("bytes", audio.length()).put("destination", storage.destination()));
            Uri uri = storage.forViewing(receipt.getString("uri"));
            compare(c, audio, uri);
            String mime = c.getContentResolver().getType(uri);
            verify(mime != null && mime.startsWith("audio/"), "unexpected M4A content type " + mime);
            MediaExtractor probe = new MediaExtractor();
            try {
                probe.setDataSource(c, uri, null);
                verify(probe.getTrackCount() == 1, "extra tracks left in M4A");
                MediaFormat track = probe.getTrackFormat(0);
                verify(MediaFormat.MIMETYPE_AUDIO_AAC.equals(track.getString(MediaFormat.KEY_MIME)), "missing AAC track");
            } finally { probe.release(); }
            play(c, uri);
        } finally {
            if (receipt != null) storage.delete(receipt);
            if (audio.exists()) verify(audio.delete(), "failed to remove test audio");
            if (video.exists()) verify(video.delete(), "failed to remove test video");
        }
    }
    private static void checkPlaybackActions() {
        String base = "https://y.qq.com/n/ryqq/songDetail/";
        for (String song : new String[]{"00AbC9", "a?other=1", "a%2Fb", "x#y"}) {
            try {
                MainActivity.musicPageIntent(KingBox.musicPage(base + song));
                throw new AssertionError("unexpected QQ handoff");
            } catch (IllegalArgumentException expected) {
                verify("请在应用内选择版本".equals(expected.getMessage()), "unexpected QQ action");
            }
        }
        Uri original = KingBox.musicPage("https://music.163.com/song?id=1");
        verify(original.equals(MainActivity.musicPageIntent(original).getData()), "other platform page");
        for (String site : new String[]{"www.kugou.com", "www.kuwo.cn", "music.163.com", "y.qq.com"}) {
            verify(site.equals(KingBox.musicPage("https://" + site + "/").getHost()), "missing music site");
        }
        for (String bad : new String[]{"http://y.qq.com/", "content://music.163.com/",
                "https://y.qq.com.example.org/", "https://www.kuwo.cn@other.org/", "https://www.kugou.com:81/"}) {
            try {
                KingBox.musicPage(bad);
                throw new AssertionError("accepted unsafe music site");
            } catch (IllegalArgumentException expected) {
                verify("曲目页面无效".equals(expected.getMessage()), "unexpected validation error");
            }
        }
        verify("media-network".equals(MusicPlaybackService.mediaError(1, MediaPlayer.MEDIA_ERROR_IO)), "I/O");
        verify("media-timeout".equals(MusicPlaybackService.mediaError(1, MediaPlayer.MEDIA_ERROR_TIMED_OUT)), "timeout");
        verify("media-format".equals(MusicPlaybackService.mediaError(1, MediaPlayer.MEDIA_ERROR_UNSUPPORTED)), "format");
        verify("media-unknown".equals(MusicPlaybackService.mediaError(1, 0)), "unknown error");
    }
    private void checkStorage() throws Exception {
        verify(Build.VERSION.SDK_INT >= 29, "This suite needs Android 10 or newer");
        Context c = getTargetContext();
        Storage storage = new Storage(c);
        File source = new File(storage.staging, "kb-qa-" + UUID.randomUUID() + ".wav");
        File lib = new File(c.getApplicationInfo().nativeLibraryDir);
        File tool = new File(lib, "libffmpeg.so");
        if (!tool.isFile()) tool = new File(lib, "libffmpeg_x86_64.so");
        verify(tool.canExecute(), "installed media library is not executable");
        checkSoundtrack(c, storage, tool);
        verify(!source.exists(), "test name collision");
        List<JSONObject> written = new ArrayList<>();
        try {
            ffmpeg(tool.toString(), "-nostdin", "-v", "error", "-n",
                    "-f", "lavfi", "-i", "anullsrc=r=16000:cl=mono", "-t", "1.2", "-c:a", "pcm_s16le",
                    source.getAbsolutePath());
            verify(source.length() > 38000, "missing silent fixture");
            JSONObject request = new JSONObject().put("path", source.getPath()).put("bytes", source.length())
                    .put("destination", storage.destination());
            written.add(storage.publish(request));
            written.add(storage.publish(request));
            verify(!written.get(0).getString("uri").equals(written.get(1).getString("uri")), "overwrote previous export");
            for (JSONObject file : written) {
                verify(file.getLong("bytes") == source.length(), "incorrect receipt");
                compare(c, source, storage.forViewing(file.getString("uri")));
            }
            Uri exported = storage.forViewing(written.get(0).getString("uri"));
            Intent chooser = MainActivity.fileIntent(exported, "audio/wav", true);
            verify(Intent.ACTION_CHOOSER.equals(chooser.getAction()), "expected Android Sharesheet");
            Intent send = chooser.getParcelableExtra(Intent.EXTRA_INTENT);
            verify(Intent.ACTION_SEND.equals(send.getAction()) && "audio/wav".equals(send.getType()), "invalid audio intent");
            verify(exported.equals(send.getParcelableExtra(Intent.EXTRA_STREAM))
                    && exported.equals(send.getClipData().getItemAt(0).getUri()), "shared wrong output");
            verify((send.getFlags() & (Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION))
                    == Intent.FLAG_GRANT_READ_URI_PERMISSION, "share grant must be read only");
            play(c, exported);
            boolean refused = false;
            try {
                storage.delete(new JSONObject(written.get(0).toString()).put("bytes", 1));
            } catch (java.io.IOException expected) {
                refused = true;
            }
            verify(refused, "accepted stale receipt");
            String second = written.get(1).getString("uri");
            String expired = "content://kb.test.invalid/tree/unused/document/unused%2Ftest";
            JSONArray handles = new JSONArray().put(exported.toString()).put(second).put(expired);
            JSONObject locations = storage.locations(handles);
            verify("present".equals(locations.getString(second)) && "present".equals(locations.getString(exported.toString()))
                    && "access".equals(locations.getString(expired)), "incorrect provider permissions");
            storage.delete(written.get(0));
            written.remove(0);
            locations = storage.locations(handles);
            verify("missing".equals(locations.getString(exported.toString()))
                && "present".equals(locations.getString(second)), "stale media handle still counted as a file");
            if (Build.VERSION.SDK_INT >= 29) {
                android.content.ContentValues move = new android.content.ContentValues();
                move.put(android.provider.MediaStore.MediaColumns.RELATIVE_PATH, android.os.Environment.DIRECTORY_DOWNLOADS + "/");
                verify(c.getContentResolver().update(Uri.parse(second), move, null, null) == 1, "test move failed");
                verify("moved".equals(storage.locations(handles).getString(second)), "move not detected");
            }
            compare(c, source, storage.forViewing(written.get(0).getString("uri")));
            verify(storage.forViewing(source.getAbsolutePath()).getScheme().equals("content"), "file provider unavailable");
        } finally {
            for (JSONObject f : written) storage.delete(f);
            if (source.exists()) verify(source.delete(), "failed to remove test sample");
        }
    }
}
