package com.kingbox.app;

import android.app.Application;
import android.content.Context;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.webkit.CookieManager;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.lang.ref.WeakReference;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Process owner for JNI. No Activity or WebView crosses the native boundary. */
public final class KingBox extends Application {
    private native void initEngine(String files, String downloads, String ffmpeg);
    private native void sendEvent(boolean fromDevice, String event);

    private final ExecutorService events = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private volatile WeakReference<MainActivity> screen = new WeakReference<>(null);
    private volatile String bootFailure;
    private Storage storage;

    @Override public void onCreate() {
        super.onCreate();
        events.execute(() -> {
            try {
                storage = new Storage(this);
                File libs = new File(getApplicationInfo().nativeLibraryDir);
                File tool = new File(libs, "libffmpeg.so");
                if (!tool.isFile()) tool = new File(libs, "libffmpeg_x86_64.so");
                System.loadLibrary("kingbox");
                initEngine(getFilesDir().getAbsolutePath(), storage.staging.getPath(), tool.getPath());
            } catch (Exception | LinkageError error) {
                bootFailure = error.getClass().getSimpleName();
                report(bootFailure);
            }
        });
    }

    static KingBox from(Context context) {
        return (KingBox) context.getApplicationContext();
    }

    void attach(MainActivity activity) {
        screen = new WeakReference<>(activity);
        if (bootFailure != null) report(bootFailure);
    }
    void detach(MainActivity activity) {
        if (screen.get() == activity) screen.clear();
    }
    static String message(Throwable error) {
        return error.getMessage() == null ? error.getClass().getSimpleName() : error.getMessage();
    }
    private void report(String reason) {
        Log.e("KingBox", reason);
        main.post(() -> {
            MainActivity activity = screen.get();
            if (activity != null) activity.failure(bootFailure == null ? "暂时无法完成，请再试一次" : "请检查存储空间或重新安装应用");
        });
    }
    static JSONObject pair(String name, Object value) {
        try {
            return new JSONObject().put(name, value);
        } catch (JSONException e) {
            throw new IllegalArgumentException(e);
        }
    }
    void persistLogin() {
        events.execute(() -> {
            try { CookieManager.getInstance().flush(); }
            catch (RuntimeException error) { Log.w("KingBox", "Login storage " + error.getClass().getSimpleName()); }
        });
    }
    void device(String name, String arg) {
        device(name, pair("arg", arg));
    }
    void device(String name, JSONObject value) {
        try {
            value.put("name", name);
            submit(true, value.toString());
        } catch (JSONException e) {
            report(e.getClass().getSimpleName());
        }
    }
    boolean coexist() {
        return getSharedPreferences("kb.audio", MODE_PRIVATE).getBoolean("coexist", false);
    }
    void browser(String raw) {
        if (raw == null || raw.length() > 1024 * 1024) {
            report("界面消息过大");
            return;
        }
        try {
            JSONObject event = new JSONObject(raw);
            String name = event.getString("name");
            if ("bars".equals(name)) {
                MainActivity activity = screen.get();
                if (activity != null) activity.bars(event.getString("arg"), event.getString("navigation"),
                        event.getJSONArray("stops"));
                return;
            }
            if ("boot".equals(name)) raw = event.put("coexist", coexist()).toString();
            submit(false, raw);
        } catch (Exception e) {
            report(e.getClass().getSimpleName());
        }
    }
    private void submit(boolean nativeSource, String payload) {
        events.execute(() -> {
            if (bootFailure != null) {
                report(bootFailure);
                return;
            }
            try {
                sendEvent(nativeSource, payload);
            } catch (Exception | LinkageError error) {
                report(error.getClass().getSimpleName());
            }
        });
    }

    private static boolean isHost(String host, String domain) {
        return domain.equals(host) || (host != null && host.endsWith("." + domain));
    }
    static boolean loginUri(Uri uri) {
        String host = uri.getHost();
        return "https".equals(uri.getScheme()) && uri.getUserInfo() == null &&
                (uri.getPort() == -1 || uri.getPort() == 443) &&
                (isHost(host, "douyin.com") || isHost(host, "iesdouyin.com"));
    }
    static Uri musicPage(String input) {
        Uri uri = Uri.parse(input);
        String site = uri.getEncodedAuthority();
        if (!"https".equals(uri.getScheme()) ||
                !("music.163.com".equals(site) || "www.kuwo.cn".equals(site)
                || "www.kugou.com".equals(site) || "y.qq.com".equals(site))) {
            throw new IllegalArgumentException("曲目页面无效");
        }
        return uri;
    }
    // A completed share can arrive while another activity is covering KingBox.
    // Keep it in memory on the main thread, never persist grants or an intent.
    private Uri waitingAudio;
    private String waitingMime;
    void resumeShares() {
        MainActivity activity = screen.get();
        if (waitingAudio != null && activity != null && activity.canPresentShare()) {
            Uri audio = waitingAudio;
            String mime = waitingMime;
            waitingAudio = null;
            waitingMime = null;
            activity.viewFile(audio, mime, true);
        }
    }

    // UI effects are posted without waiting. Only a dedicated Rust list worker
    // can wait for the result of a first-party browser read.
    public String invoke(String name, String raw) {
        try {
            // Rust already serialized this presentation-only envelope. Keep the
            // original message intact and avoid an Android JSON tree per frame.
            Object result;
            if ("render".equals(name)) {
                MainActivity target = screen.get();
                if (target != null) main.post(() -> {
                    if (target == screen.get()) target.render(raw);
                });
                result = null;
            } else {
                result = platform(name, new JSONObject(raw));
            }
            return pair("ok", true).put("data", result == null ? JSONObject.NULL : result).toString();
        } catch (Exception e) {
            Log.w("KingBox", "Android operation failed: " + name + " " + e.getClass().getSimpleName());
            try {
                return pair("ok", false).put("error", message(e)).toString();
            } catch (JSONException invalid) {
                throw new IllegalStateException(invalid);
            }
        }
    }

    private void requestNotifications() {
        main.post(() -> {
            MainActivity target = screen.get();
            if (target != null) target.notifications();
        });
    }
    private Object platform(String name, JSONObject args) throws Exception {
        switch (name) {
            case "destination": return storage.destination();
            case "treeInfo": return storage.treeInfo(Uri.parse(args.getString("uri")));
            case "fileLocations": return storage.locations(args.getJSONArray("uris"));
            case "publish": return storage.publish(args);
            case "deleteDocument": storage.delete(args); return null;
            case "scan": storage.scan(args.getString("path")); return null;
            case "douyinList": {
                MainActivity current = screen.get();
                if (current == null) throw new IllegalStateException("抖音页面已关闭");
                return current.douyinLists.read(args.getString("url"), args.getString("desktopAgent"));
            }
            case "session": {
                Uri uri = Uri.parse(args.getString("url"));
                if (!loginUri(uri)) throw new SecurityException("无效的登录域名");
                String cookie = CookieManager.getInstance().getCookie(uri.toString());
                return cookie == null ? "" : cookie;
            }
            case "webReady": {
                JSONArray apps = new JSONArray();
                if (getPackageManager().getLaunchIntentForPackage("com.ss.android.ugc.aweme") != null) apps.put("抖音");
                return pair("ready", true).put("apps", apps);
            }
            case "forgetSite": {
                if (!loginUri(Uri.parse(args.getString("url")))) throw new SecurityException("登录站点无效");
                MainActivity current = screen.get();
                if (current != null) main.post(current.douyinLists::close);
                // The official Douyin pages are the only cookie-based login in KingBox.
                // Browser apps and the separate Bilibili Rust session are unaffected.
                CookieManager store = CookieManager.getInstance();
                store.removeAllCookies(null);
                store.flush();
                return null;
            }
            case "coexist": {
                boolean enabled = args.getBoolean("enabled");
                getSharedPreferences("kb.audio", MODE_PRIVATE).edit().putBoolean("coexist", enabled).apply();
                main.post(MusicPlaybackService::focusChanged);
                return pair("enabled", enabled);
            }
            case "audio":
                if ("load".equals(args.optString("op"))) requestNotifications();
                main.post(() -> MusicPlaybackService.command(this, args));
                return null;
            case "downloadState":
                int count = args.getInt("running") + args.getInt("waiting");
                if (count > 0) requestNotifications();
                DownloadService.update(this, count);
                return null;
            case "openFile":
            case "shareFile": {
                Uri uri = storage.forViewing(args.getString("path"));
                String type = getContentResolver().getType(uri);
                if ("shareFile".equals(name) && args.optBoolean("audio")) {
                    main.post(() -> {
                        waitingAudio = uri;
                        waitingMime = type != null && type.startsWith("audio/") ? type : "audio/*";
                        resumeShares();
                    });
                    return null;
                }
                MainActivity activity = screen.get();
                if (activity == null) throw new IllegalStateException("请在前台打开文件");
                main.post(() -> activity.viewFile(uri, type, "shareFile".equals(name)));
                return null;
            }
            case "webOpen":
                if (!loginUri(Uri.parse(args.getString("url")))) throw new SecurityException("登录页面无效");
                break;
            case "loginHint": case "openDouyin": case "openDouyinProfile": case "musicPage":
            case "paste": case "ready": case "background": case "pickDir": case "webClose": case "progress":
                break;
            default: throw new IllegalArgumentException("不支持的系统操作");
        }
        MainActivity target = screen.get();
        if (target == null) {
            if ("progress".equals(name) || "webClose".equals(name)) return null;
            throw new IllegalStateException("请先打开应用");
        }
        main.post(() -> {
            if (target == screen.get()) target.apply(name, args);
        });
        return null;
    }
}
