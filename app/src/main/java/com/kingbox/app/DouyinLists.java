package com.kingbox.app;

import android.app.Activity;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.webkit.CookieManager;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import org.json.JSONObject;
import org.json.JSONTokener;

import java.io.IOException;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/**
 * The user's own lists are read from the official page in the login browser's
 * cookie store. No app message port, Java interface, login form or filesystem
 * is exposed to that document. The transient page is never the app UI.
 */
class DouyinLists extends WebViewClient {
    private static final String ORIGIN = "https://www.douyin.com";
    private static final String HOME = ORIGIN + "/user/self";
    private static final int TIMEOUT_SECONDS = 20;
    private static final int IDLE_MS = 30_000;
    private final Activity activity;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Set<Read> pending = new HashSet<>();
    private final Runnable release = this::close;
    private WebView page;
    private boolean ready;
    private long sequence;

    DouyinLists(Activity activity) {
        this.activity = activity;
    }

    private static boolean official(String url) {
        if (url == null || !url.startsWith(ORIGIN + "/")) return false;
        Uri uri = Uri.parse(url);
        return "https".equals(uri.getScheme()) && "www.douyin.com".equals(uri.getEncodedAuthority());
    }

    static boolean allowed(String url) {
        if (!official(url) || url.length() > 2048) return false;
        Uri uri = Uri.parse(url);
        if (uri.getFragment() != null || uri.getQuery() == null) return false;
        switch (uri.getEncodedPath()) {
            case "/aweme/v1/web/history/read/":
            case "/aweme/v1/web/collects/list/":
            case "/aweme/v1/web/collects/video/list/":
            case "/aweme/v1/web/aweme/favorite/":
            case "/aweme/v1/web/aweme/post/":
            case "/aweme/v1/web/watchlater/list/":
                return true;
            default:
                return false;
        }
    }

    // Only called by a Rust list worker, never by the main or UI-event thread.
    // Keep the JSON as text all the way to serde_json. IDs and cursors can
    // exceed JS's 53-bit number precision, even if the server sends no *_str.
    String read(String url, String agent) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) throw new IllegalStateException("主线程无法等待列表");
        if (!allowed(url)) throw new SecurityException("不支持的抖音列表");
        Read read = new Read(url);
        main.post(() -> enqueue(read, agent));
        try {
            String encoded = read.done.get(TIMEOUT_SECONDS, TimeUnit.SECONDS);
            Object value = new JSONTokener(encoded).nextValue();
            if (!(value instanceof String)) throw new IOException("未收到抖音列表");
            String body = (String) value;
            if ("!401".equals(body)) throw new IOException("抖音登录已失效");
            if ("!403".equals(body)) throw new IOException("请在抖音确认访问权限");
            if (!body.startsWith("{")) throw new IOException("未收到抖音列表");
            return body;
        } finally {
            // A slow previous tab must not tear down a newer in-flight read.
            if (read.done.cancel(false)) main.post(read::cancel);
        }
    }

    private void enqueue(Read read, String agent) {
        if (read.done.isDone()) return;
        if (activity.isFinishing() || activity.isDestroyed()) {
            read.done.completeExceptionally(new IOException("页面已关闭"));
            return;
        }
        main.removeCallbacks(release);
        pending.add(read);
        try {
            if (page == null) {
                page = new WebView(activity);
                WebSettings settings = page.getSettings();
                settings.setAllowContentAccess(false);
                settings.setAllowFileAccess(false);
                settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
                settings.setMediaPlaybackRequiresUserGesture(true);
                settings.setBlockNetworkImage(true);
                settings.setJavaScriptEnabled(true);
                settings.setDomStorageEnabled(true);
                settings.setUserAgentString(agent);
                CookieManager.getInstance().setAcceptThirdPartyCookies(page, false);
                page.setWebViewClient(this);
                page.loadUrl(HOME);
            } else if (ready) {
                read.start();
            }
        } catch (RuntimeException error) {
            android.util.Log.w("KingBox", "Douyin list page: " + error.getClass().getSimpleName());
            close();
        }
    }

    @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest req) {
        return !official(req.getUrl().toString());
    }
    @Override public void onReceivedError(WebView view, WebResourceRequest req, WebResourceError err) {
        if (view == page && req.isForMainFrame()) close();
    }
    @Override public void onReceivedHttpError(WebView view, WebResourceRequest req, WebResourceResponse err) {
        if (view == page && req.isForMainFrame() && err.getStatusCode() >= 400) close();
    }
    @Override public boolean onRenderProcessGone(WebView view, RenderProcessGoneDetail detail) {
        if (view == page) close();
        return true;
    }
    @Override public void onPageFinished(WebView view, String url) {
        if (view != page || ready) return;
        if (!official(url) || !official(view.getUrl())) {
            close();
            return;
        }
        ready = true;
        for (Read read : new ArrayList<>(pending)) read.start();
    }

    // Called on the main thread on logout, leaving the app, or idle expiry.
    void close() {
        main.removeCallbacks(release);
        for (Read read : pending) {
            main.removeCallbacks(read);
            read.done.completeExceptionally(new IOException("抖音页面已关闭"));
        }
        pending.clear();
        ready = false;
        WebView old = page;
        page = null;
        if (old != null) {
            old.setWebViewClient(new WebViewClient());
            old.destroy();
        }
    }

    // evaluateJavascript does not await Promises. Give simultaneous tab
    // requests separate slots, then take and delete only that read's result.
    private final class Read implements Runnable {
        final String url;
        final CompletableFuture<String> done = new CompletableFuture<>();
        String key;
        String poll;

        Read(String url) { this.url = url; }

        void start() {
            if (!pending.contains(this)) return;
            key = "__kbList" + (++sequence);
            poll = String.format(java.util.Locale.ROOT, """
                (() => {
                  if (location.origin !== 'https://www.douyin.com') return false;
                  const state = window.%1$s;
                  if (!state) return false;
                  if (state.result === null) return null;
                  delete window.%1$s;
                  return state.result;
                })()
                """, key);
            String script = String.format(java.util.Locale.ROOT, """
                (() => {
                  if (location.origin !== 'https://www.douyin.com') return false;
                  const state = window.%s = {result: null};
                  (async () => {
                    try {
                      const res = await fetch(%s, {method: 'GET', mode: 'same-origin',
                        credentials: 'same-origin', redirect: 'error', cache: 'no-store'});
                      if (!res.ok) { state.result = '!' + res.status; return; }
                      const raw = (await res.text()).trim();
                      state.result = raw.length <= 8388608 ? raw : '!size';
                    } catch (error) { state.result = '!network'; }
                  })();
                  return true;
                })()
                """, key, JSONObject.quote(url));
            page.evaluateJavascript(script, value -> {
                if ("true".equals(value)) schedule();
                else finish("false");
            });
        }

        private void cancel() {
            if (!pending.remove(this)) return;
            main.removeCallbacks(this);
            if (pending.isEmpty()) {
                close();
            } else if (key != null) {
                page.evaluateJavascript("delete window." + key, null);
            }
        }

        private void schedule() {
            if (pending.contains(this)) main.postDelayed(this, 110);
        }

        @Override public void run() {
            if (!pending.contains(this)) return;
            page.evaluateJavascript(poll, value -> {
                if ("null".equals(value)) schedule();
                else finish(value);
            });
        }

        private void finish(String value) {
            if (!pending.remove(this)) return;
            done.complete(value);
            if (pending.isEmpty()) {
                // A document replaced during navigation cannot serve a retry.
                if ("false".equals(value)) close();
                else main.postDelayed(release, IDLE_MS);
            }
        }
    }
}
