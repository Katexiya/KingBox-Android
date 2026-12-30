package com.kingbox.app;

import android.Manifest;
import android.app.Activity;
import android.app.UiModeManager;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.webkit.CookieManager;
import android.webkit.WebChromeClient;
import android.webkit.WebMessage;
import android.webkit.WebMessagePort;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.TextView;
import android.widget.Toast;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.webkit.WebViewAssetLoader;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import java.io.ByteArrayInputStream;
import java.io.File;

/** Platform window. Only the fixed local document receives a message port. */
public final class MainActivity extends Activity {
    private static final String ORIGIN = "https://appassets.androidplatform.net";
    private static final String HOME = ORIGIN + "/assets/web/index.html";
    private static final String UPGRADE = "file:///android_asset/web/upgrade.html";
    private static final int PICK_DIR = 31;
    private KingBox app;
    private WindowFrame frame;
    private WebView web;
    private LaunchCover cover;
    private WebMessagePort port;
    private LoginView login;
    final DouyinLists douyinLists = new DouyinLists(this);
    private boolean ready;
    private enum FirstPaint { PENDING, DRAWN, FAILED }
    private FirstPaint firstPaint = FirstPaint.PENDING;
    private final Runnable startupTimeout = () -> {
        if (firstPaint == FirstPaint.PENDING) failure("启动时间过长，请检查系统 WebView 和本地存储");
    };
    private boolean keyboardVisible;
    private int safeTop = -1;
    private int postedTop = -1;
    private boolean darkStatusIcons;
    private String previous = "{}";
    private Intent pending;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        app = KingBox.from(this);
        Window window = getWindow();
        WindowCompat.setDecorFitsSystemWindows(window, false);
        if (Build.VERSION.SDK_INT >= 28) {
            // Use the app background in the side gutter instead of a black
            // system strip. applyInsets() still keeps controls clear of the hole.
            WindowManager.LayoutParams attrs = window.getAttributes();
            attrs.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= 30
                    ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                    : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            window.setAttributes(attrs);
        }
        frame = new WindowFrame(this);
        setContentView(frame);
        // Installing the decor reads contrast defaults from the theme. Set
        // these afterwards, before painting the launch frame or first page.
        window.setStatusBarColor(Color.TRANSPARENT);
        if (Build.VERSION.SDK_INT >= 29) {
            window.setStatusBarContrastEnforced(false);
            window.setNavigationBarContrastEnforced(false);
        }
        // Some launchers still supply a starting surface. Never hold it.
        if (Build.VERSION.SDK_INT >= 31) {
            getSplashScreen().setOnExitAnimationListener(splash -> splash.remove());
        }
        pending = state == null ? getIntent() : null;
        app.attach(this);
        try {
            android.content.SharedPreferences prefs = getSharedPreferences("kb.splash", MODE_PRIVATE);
            String color = prefs.getString("splash_bg", null);
            boolean upgrade = !prefs.getBoolean("rust_view", false)
                    && (new File(getFilesDir(), "config.json").exists() || color != null);
            boolean systemNight = (getResources().getConfiguration().uiMode
                    & android.content.res.Configuration.UI_MODE_NIGHT_MASK)
                    == android.content.res.Configuration.UI_MODE_NIGHT_YES;
            boolean night = color != null && color.matches("#[0-9a-fA-F]{6}")
                    ? Color.luminance(Color.parseColor(color)) <= .45 : systemNight;
            // The persisted palette is also the one just drawn. Chromium
            // storage can lag a theme change across process termination.
            // On legacy upgrades the existing importer supplies preferences.
            if (!upgrade) previous = KingBox.pair("launchNight", night ? "1" : "0").toString();
            String paper = night ? "#0b2035" : "#eae6d2";
            paintBars(paper, paper);
            if (state == null) {
                cover = new LaunchCover(this, night);
                frame.addView(cover, new FrameLayout.LayoutParams(-1, -1));
                // Submit the cloud before the WebView constructor occupies
                // the main thread. No timer or wait for the large bitmap.
                frame.post(() -> startContent(upgrade, paper));
            } else {
                startContent(upgrade, paper);
            }
        } catch (RuntimeException e) {
            windowError("startup",e,"启动失败，请重新打开应用");
        }
    }

    private void startContent(boolean upgrade, String paper) {
        if (isDestroyed() || isFinishing() || firstPaint != FirstPaint.PENDING) return;
        if (Build.VERSION.SDK_INT >= 31 && !setTranslucent(false))
            android.util.Log.w("KingBox", "Window did not change to opaque");
        try {
            if (cover != null) cover.exposed();
            web = new WebView(this);
            if (cover == null) web.setVisibility(View.INVISIBLE);
            web.setBackgroundColor(Color.parseColor(paper));
            // A plain, non-clickable decoration can fade out over the live view.
            // Keeping the WebView opaque avoids a permanent compositing cost.
            frame.addView(web, 0, new FrameLayout.LayoutParams(-1, -1));
            // Back can close the IME without clearing HTML input focus. Use the
            // actual system insets instead of inferring keyboard state from focus.
            ViewCompat.setOnApplyWindowInsetsListener(frame, (view, insets) -> {
                applyInsets(insets);
                return insets;
            });
            web.addOnLayoutChangeListener((view, l, t, r, b, ol, ot, or, ob) -> {
                WindowInsetsCompat insets = ViewCompat.getRootWindowInsets(view);
                if (insets != null) applyInsets(insets);
            });
            WebSettings s = web.getSettings();
            s.setJavaScriptEnabled(true);
            s.setDomStorageEnabled(true);
            s.setAllowFileAccess(false);
            s.setAllowContentAccess(false);
            s.setAllowFileAccessFromFileURLs(false);
            s.setAllowUniversalAccessFromFileURLs(false);
            s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
            s.setSupportMultipleWindows(false);
            CookieManager.getInstance().setAcceptThirdPartyCookies(web, false);
            WebViewAssetLoader assets = new WebViewAssetLoader.Builder()
                    .addPathHandler("/assets/", new WebViewAssetLoader.AssetsPathHandler(this)).build();
            web.setWebViewClient(new WebViewClient() {
                @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                    return true;
                }
                @Override public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                    Uri uri = request.getUrl();
                    if (UPGRADE.equals(uri.toString())) return null;
                    if (WebViewAssetLoader.DEFAULT_DOMAIN.equals(uri.getHost())) {
                        WebResourceResponse response = assets.shouldInterceptRequest(uri);
                        if (response != null) return response;
                    } else if (!request.isForMainFrame() && "https".equals(uri.getScheme())) {
                        // External images only, as constrained by the document CSP.
                        return null;
                    }
                    return new WebResourceResponse("text/plain", "UTF-8", new ByteArrayInputStream(new byte[0]));
                }
                @Override public void onPageFinished(WebView view, String url) {
                    if (UPGRADE.equals(url)) {
                        // Import just the three old UI preferences from the prior file origin.
                        view.evaluateJavascript("(()=>{const d={};for(const k of ['kb.ui.theme','kb.ui.night','kb.music.fav']){const x=localStorage.getItem(k);if(x!==null)d[k]=x}return d})()", value -> {
                            if (value != null && value.startsWith("{") && value.length() < 512 * 1024) previous = value;
                            if (!isDestroyed()) view.loadUrl(HOME);
                        });
                    } else if (HOME.equals(url) && HOME.equals(view.getUrl()) && port == null) {
                        connect(view);
                    }
                }
                @Override public void onReceivedError(WebView view, WebResourceRequest request,
                                                       android.webkit.WebResourceError error) {
                    if (request.isForMainFrame() && HOME.equals(request.getUrl().toString()))
                        failure("请重新打开应用或更新系统 WebView");
                }
            });
            web.setWebChromeClient(new WebChromeClient() {
                @Override public void onProgressChanged(WebView view, int percent) {
                    if (cover != null && HOME.equals(view.getUrl())) cover.progress(percent);
                }
            });
            web.loadUrl(upgrade ? UPGRADE : HOME);
            web.postDelayed(startupTimeout, 10000);
        } catch (RuntimeException e) {
            windowError("startup",e,"请检查 Android 系统 WebView 是否可用");
        }
    }

    // Let one continuous WebView surface draw under the status bar, including
    // during transitions. Reserve the cutout once, without resizing for each tab.
    private void applyInsets(WindowInsetsCompat insets) {
        int bars = WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout();
        Insets safe = insets.getInsets(bars);
        Insets room = insets.getInsets(bars | WindowInsetsCompat.Type.ime());
        if (frame.getPaddingLeft() != room.left || frame.getPaddingRight() != room.right
                || frame.getPaddingBottom() != room.bottom) {
            frame.setPadding(room.left, 0, room.right, room.bottom);
        }
        safeTop = safe.top;
        if (login != null && login.getPaddingTop() != safeTop)
            login.setPadding(0, safeTop, 0, 0);
        if (!ready || port == null) return;
        JSONArray ops = new JSONArray();
        if (postedTop != safeTop) {
            postedTop = safeTop;
            float css = safeTop / getResources().getDisplayMetrics().density;
            ops.put(new JSONArray().put("style").put("$html").put("--top").put(css + "px"));
        }
        boolean visible = insets.isVisible(WindowInsetsCompat.Type.ime()) && login == null;
        if (visible != keyboardVisible) {
            keyboardVisible = visible;
            ops.put(new JSONArray().put("class").put("$body").put("typing").put(visible));
        }
        if (ops.length() > 0)
            port.postMessage(new WebMessage(KingBox.pair("ops", ops).toString()));
    }

    private void connect(WebView view) {
        WebMessagePort[] channel = view.createWebMessageChannel();
        postedTop = -1;
        port = channel[0];
        port.setWebMessageCallback(new WebMessagePort.WebMessageCallback() {
            @Override public void onMessage(WebMessagePort source, WebMessage message) {
                if (port != source || !HOME.equals(view.getUrl())) return;
                if ("mounted".equals(message.getData())) {
                    // The engine can be ready before Chromium has a drawable
                    // home. Do not expose a blank or partially composed frame.
                    view.postVisualStateCallback(0, new WebView.VisualStateCallback() {
                        @Override public void onComplete(long requestId) {
                            if (port != source || isDestroyed() || firstPaint != FirstPaint.PENDING) return;
                            firstPaint = FirstPaint.DRAWN;
                            view.removeCallbacks(startupTimeout);
                            view.setVisibility(View.VISIBLE);
                            if (cover != null) cover.handoff();
                        }
                    });
                } else app.browser(message.getData());
            }
        });
        view.postWebMessage(new WebMessage(previous, new WebMessagePort[]{channel[1]}), Uri.parse(ORIGIN));
        previous = "{}";
    }

    void render(String payload) {
        if (isDestroyed() || isFinishing() || port == null) return;
        try {
            port.postMessage(new WebMessage(payload));
        } catch (RuntimeException e) {
            windowError("render", e, "暂时无法更新界面，请稍后重试");
        }
    }

    void apply(String op, JSONObject args) {
        if (isDestroyed() || isFinishing()) return;
        try {
            switch (op) {
                case "ready":
                    ready = true;
                    ViewCompat.requestApplyInsets(frame);
                    getSharedPreferences("kb.splash", MODE_PRIVATE).edit().putBoolean("rust_view", true).apply();
                    consumeIntent();
                    app.resumeShares();
                    break;
                case "progress": {
                    JSONArray ops = new JSONArray().put(new JSONArray().put("text").put("ovMsg").put(args.optString("msg")))
                            .put(new JSONArray().put("text").put("ovPct").put(Math.round(args.optDouble("pct")) + "%"));
                    if (port != null) port.postMessage(new WebMessage(KingBox.pair("ops", ops).toString()));
                    break;
                }
                case "paste":
                    paste(args.getString("field"));
                    break;
                case "background": moveTaskToBack(true); break;
                case "pickDir":
                    startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).addFlags(
                            Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION |
                            Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION | Intent.FLAG_GRANT_PREFIX_URI_PERMISSION), PICK_DIR);
                    break;
                case "webOpen":
                    douyinLists.close();
                    closeLogin();
                    login = new LoginView(this, args.getString("home"), args.getString("url"),
                            args.getString("desktopAgent"), !darkStatusIcons);
                    login.setPadding(0, Math.max(0, safeTop), 0, 0);
                    frame.addView(login, new FrameLayout.LayoutParams(-1, -1));
                    updateStatusIcons();
                    break;
                case "webClose": closeLogin(); break;
                case "loginHint":
                    if (login != null) login.hint(args.getString("message"));
                    break;
                case "openDouyin": openDouyin(args); break;
                case "openDouyinProfile": openDouyinProfile(args); break;
                case "musicPage":
                    startActivity(musicPageIntent(KingBox.musicPage(args.getString("url"))));
                    break;
                default: throw new IllegalArgumentException("未知的窗口操作");
            }
        } catch (Exception e) {
            if ("webOpen".equals(op)) {
                app.device("webClosed","cancel");
                windowError(op,e,"请更新系统 WebView 后重新登录");
            } else if ("musicPage".equals(op)) {
                windowError(op,e,"无法打开曲目页面，请检查浏览器");
            } else {
                windowError(op,e,"暂时无法完成，请稍后重试");
            }
        }
    }

    static Intent musicPageIntent(Uri page) {
        // QQ playback and recovery stay in KingBox. Keep the HTTPS referer
        // valid for MediaPlayer without accepting it as an external action.
        if ("y.qq.com".equals(page.getHost())) throw new IllegalArgumentException("请在应用内选择版本");
        return new Intent(Intent.ACTION_VIEW, page);
    }

    /** One foreground tap, one plain text read. Never dereference clipboard URIs. */
    private void paste(String field) {
        if (!ready || !hasWindowFocus() || login != null || port == null ||
                !("videoInput".equals(field) || "musicKw".equals(field))) {
            throw new IllegalStateException("请在前台选择粘贴");
        }
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        ClipData clip = clipboard.getPrimaryClip();
        CharSequence text = clip == null || clip.getItemCount() == 0 ? null : clip.getItemAt(0).getText();
        if (text == null || text.toString().trim().isEmpty()) {
            failure("剪贴板里没有文字");
            return;
        }
        if (text.length() > 16384) {
            failure("内容太长，请只复制分享链接");
            return;
        }
        JSONArray op = new JSONArray().put("paste").put(field).put(text.toString().trim());
        port.postMessage(new WebMessage(KingBox.pair("ops", new JSONArray().put(op)).toString()));
    }

    private void windowError(String op, Exception error, String hint) {
        android.util.Log.e("KingBox",op + " " + error.getClass().getSimpleName());
        failure(hint);
    }

    void failure(String msg) {
        if (isDestroyed() || isFinishing()) return;
        if (firstPaint != FirstPaint.PENDING) {
            Toast.makeText(this, msg, Toast.LENGTH_LONG).show();
            return;
        }
        firstPaint = FirstPaint.FAILED;
        if (web != null) web.removeCallbacks(startupTimeout);
        if (cover != null) cover.dispose();
        TextView prompt = new TextView(this);
        prompt.setText(getString(R.string.startup_failed, msg));
        prompt.setTextSize(17);
        prompt.setPadding(54, 90, 54, 54);
        prompt.setTextColor(Color.DKGRAY);
        prompt.setBackgroundColor(Color.WHITE);
        frame.addView(prompt, new FrameLayout.LayoutParams(-1, -1));
    }

    void bars(String hex, String bottom, JSONArray stops) throws JSONException {
        if (!hex.matches("#[a-fA-F0-9]{6}") || !bottom.matches("#[a-fA-F0-9]{6}")) {
            throw new IllegalArgumentException("无效的系统栏颜色");
        }
        frame.setSideGradient(stops);
        boolean wasLight = darkStatusIcons;
        paintBars(hex, bottom);
        android.content.SharedPreferences prefs = getSharedPreferences("kb.splash", MODE_PRIVATE);
        if (wasLight != darkStatusIcons || !prefs.contains("splash_bg")) {
            prefs.edit().putString("splash_bg", hex).apply();
            if (Build.VERSION.SDK_INT >= 31) {
                getSystemService(UiModeManager.class).setApplicationNightMode(
                        darkStatusIcons ? UiModeManager.MODE_NIGHT_NO : UiModeManager.MODE_NIGHT_YES);
            }
        }
    }

    private void paintBars(String hex, String bottom) {
        int nav = Color.parseColor(bottom);
        darkStatusIcons = Color.luminance(Color.parseColor(hex)) > 0.45;
        boolean navLight = Color.luminance(nav) > 0.45;
        Window window = getWindow();
        window.setNavigationBarColor(Build.VERSION.SDK_INT < 26 && navLight ? Color.BLACK : Color.TRANSPARENT);
        updateStatusIcons().setAppearanceLightNavigationBars(navLight);
        frame.setBackgroundColor(nav);
    }

    private WindowInsetsControllerCompat updateStatusIcons() {
        WindowInsetsControllerCompat controller = WindowCompat.getInsetsController(getWindow(), frame);
        controller.setAppearanceLightStatusBars(darkStatusIcons);
        return controller;
    }

    void notifications() {
        if (Build.VERSION.SDK_INT < 33 || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                == PackageManager.PERMISSION_GRANTED || !hasWindowFocus()) return;
        android.content.SharedPreferences prefs = getSharedPreferences("kb.notifications", MODE_PRIVATE);
        if (prefs.getBoolean("asked", false)) return;
        prefs.edit().putBoolean("asked", true).apply();
        requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 45);
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        pending = intent;
        if (ready) consumeIntent();
    }
    private void consumeIntent() {
        Intent input = pending;
        pending = null;
        if (input == null) return;
        try {
            String action = input.getAction();
            if (DownloadService.OPEN.equals(action)) {
                app.device("openTasks", "");
                return;
            }
            String text = null;
            if (Intent.ACTION_VIEW.equals(action)) {
                text = input.getDataString();
            } else if (Intent.ACTION_SEND.equals(action) || Intent.ACTION_SEND_MULTIPLE.equals(action)) {
                CharSequence content = input.getCharSequenceExtra(Intent.EXTRA_TEXT);
                if (content != null) text = content.toString();
                ClipData clips = input.getClipData();
                if ((text == null || text.isEmpty()) && clips != null) {
                    StringBuilder lines = new StringBuilder();
                    for (int i = 0; i < clips.getItemCount() && lines.length() < 16384; i++) {
                        CharSequence line = clips.getItemAt(i).getText();
                        if (line != null) lines.append(line).append('\n');
                    }
                    text = lines.toString();
                }
            }
            if (text != null && !text.trim().isEmpty()) {
                String shared = text.substring(0, Math.min(text.length(), 16384));
                if (login != null && shared.contains("douyin.com/")) cancelLogin();
                app.device("inbound", shared);
            }
        } catch (RuntimeException e) {
            windowError("share",e,"无法读取分享内容，请直接粘贴链接");
        }
    }
    boolean canPresentShare() {
        return ready && hasWindowFocus() && login == null && !isDestroyed() && !isFinishing();
    }
    @Override public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused && ready) app.resumeShares();
    }
    static Intent fileIntent(Uri uri, String mime, boolean share) {
        String type = mime == null ? "application/octet-stream" : mime;
        Intent i = new Intent(share ? Intent.ACTION_SEND : Intent.ACTION_VIEW);
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        i.setClipData(ClipData.newRawUri("KingBox", uri));
        if (share) {
            i.setType(type).putExtra(Intent.EXTRA_STREAM, uri);
            return Intent.createChooser(i, "分享文件");
        }
        return i.setDataAndType(uri, type);
    }
    void viewFile(Uri uri, String mime, boolean share) {
        if (isDestroyed()) return;
        try {
            startActivity(fileIntent(uri, mime, share));
        } catch (RuntimeException e) {
            failure("无法打开文件，请检查是否安装了支持此格式的应用");
        }
    }

    @Override protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != PICK_DIR || resultCode != RESULT_OK) return;
        try {
            Uri tree = data == null ? null : data.getData();
            if (tree == null) throw new IllegalArgumentException("未收到系统文件夹授权");
            final int access = Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;
            if ((data.getFlags() & access) != access)
                throw new SecurityException("文件夹需要读写授权");
            getContentResolver().takePersistableUriPermission(tree, access);
            app.device("dirPicked", tree.toString());
        } catch (RuntimeException e) {
            failure("无法保留该位置的授权，请选择其他目录");
        }
    }

    private void closeLogin() {
        if (login == null) return;
        frame.removeView(login);
        login.close();
        login = null;
        updateStatusIcons();
        ViewCompat.requestApplyInsets(frame);
        app.persistLogin();
        app.resumeShares();
    }
    void cancelLogin() {
        closeLogin();
        app.device("webClosed", "cancel");
    }
    void appLoginPageReady() {
        app.persistLogin();
    }
    void checkLogin() {
        if (login != null) {
            login.hint("正在检查登录状态…");
            app.device("checkLogin", "manual");
        }
    }
    void openLocalDouyin() {
        // Launch only the installed app. This does not grant KingBox an account.
        if (launchDouyin("", false)) cancelLogin();
    }
    private void openDouyin(JSONObject args) throws JSONException {
        String id = args.has("id") ? args.getString("id") : "";
        if (args.has("id") && !id.matches("[0-9]{15,25}")) throw new IllegalArgumentException("无效的作品编号");
        launchDouyin(id, args.optBoolean("album"));
    }
    private void openDouyinProfile(JSONObject args) throws JSONException {
        String uid = args.optString("uid", "");
        String secUid = args.optString("secUid", "");
        if (!uid.matches("[0-9]{5,25}") || !secUid.matches("[A-Za-z0-9_-]{20,160}")) {
            throw new IllegalArgumentException("无效的抖音主页信息");
        }
        String query = "?sec_uid=" + Uri.encode(secUid);
        String webUrl = "https://www.douyin.com/user/" + Uri.encode(secUid);
        Intent[] candidates = new Intent[]{
                new Intent(Intent.ACTION_VIEW, Uri.parse("snssdk1128://user/profile/" + uid + query))
                        .setPackage("com.ss.android.ugc.aweme"),
                new Intent(Intent.ACTION_VIEW, Uri.parse("snssdk2329://user/profile/" + uid + query))
                        .setPackage("com.ss.android.ugc.aweme.lite"),
                new Intent(Intent.ACTION_VIEW, Uri.parse(webUrl))
                        .setPackage("com.ss.android.ugc.aweme"),
                new Intent(Intent.ACTION_VIEW, Uri.parse(webUrl))
                        .setPackage("com.ss.android.ugc.aweme.lite"),
                new Intent(Intent.ACTION_VIEW, Uri.parse(webUrl)),
        };
        for (Intent intent : candidates) {
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            try {
                startActivity(intent);
                return;
            } catch (android.content.ActivityNotFoundException | SecurityException unavailable) {
                android.util.Log.w("KingBox", "Douyin profile route unavailable: " + intent.getPackage());
            }
        }
        Toast.makeText(this, "未能打开抖音主页，请检查是否安装抖音或浏览器", Toast.LENGTH_SHORT).show();
    }
    private boolean launchDouyin(String id, boolean album) {
        String path = album ? "note/" : "video/";
        for (String pkg : new String[]{"com.ss.android.ugc.aweme","com.ss.android.ugc.aweme.lite"}) {
            Intent start = id.isEmpty() ? getPackageManager().getLaunchIntentForPackage(pkg) :
                    new Intent(Intent.ACTION_VIEW, Uri.parse("https://www.douyin.com/" + path + id)).setPackage(pkg);
            if (start != null && start.resolveActivity(getPackageManager()) != null) {
                try {
                    startActivity(start);
                    return true;
                } catch (android.content.ActivityNotFoundException | SecurityException unavailable) {
                    android.util.Log.w("KingBox", "Douyin app unavailable: " + pkg);
                }
            }
        }
        Toast.makeText(this, id.isEmpty() ? "未找到抖音，可在视频页粘贴作品链接" :
                "未能打开原作，请在抖音中查看分享链接", Toast.LENGTH_SHORT).show();
        return false;
    }
    @Override public void onBackPressed() {
        if (login != null) {
            if (!login.backToVerification()) cancelLogin();
        } else if (ready) app.device("keyBack", "");
        else super.onBackPressed();
    }
    @Override protected void onResume() {
        super.onResume();
        if (web != null) web.onResume();
        if (login != null) {
            login.resumePage();
            if (ready) app.device("checkLogin", "resume");
        } else if (ready) app.device("resume", "");
    }
    @Override protected void onPause() {
        if (login != null) {
            login.pausePage();
            // Looking up the verification SMS can briefly put this Activity
            // in the background. Flush the existing store off the UI thread.
            app.persistLogin();
        }
        if (web != null) web.onPause();
        super.onPause();
    }
    @Override protected void onStop() {
        douyinLists.close();
        super.onStop();
    }
    @Override protected void onDestroy() {
        if (cover != null) { cover.dispose(); cover = null; }
        douyinLists.close();
        app.detach(this);
        closeLogin();
        if (port != null) { port.close(); port = null; }
        if (web != null) {
            web.removeCallbacks(startupTimeout);
            frame.removeView(web);
            web.destroy();
        }
        super.onDestroy();
    }
}
