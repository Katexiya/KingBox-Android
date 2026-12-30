package com.kingbox.app;

import android.app.Instrumentation;
import android.content.Intent;
import android.net.Uri;
import android.webkit.CookieManager;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebView;

import org.json.JSONObject;

import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.Collections;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

/** Local HTTPS interception is confined to this test APK. No login or account mutations. */
final class DouyinListChecks {
    private static final String BASE = "https://www.douyin.com/aweme/v1/web/";
    private static final String QUERY = "/?aid=6383&device_platform=webapp&channel=channel_pc_web";
    private static final String FOLDERS = BASE + "collects/list" + QUERY + "&cursor=0&count=12";
    private static final String HISTORY = BASE + "history/read" + QUERY + "&max_cursor=0&count=20";
    private static final String AGENT = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
            + "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
    private final Instrumentation test;
    DouyinListChecks(Instrumentation test) { this.test = test; }

    private static void check(boolean ok, String message) {
        if (!ok) throw new AssertionError(message);
    }

    private static final class Fixture extends DouyinLists {
        final AtomicInteger pages = new AtomicInteger();
        final CountDownLatch oldTab = new CountDownLatch(1);
        final CountDownLatch newTab = new CountDownLatch(1);
        final CountDownLatch resumeTabs = new CountDownLatch(1);
        final CountDownLatch held = new CountDownLatch(1);
        final CountDownLatch release = new CountDownLatch(1);

        Fixture(MainActivity screen) { super(screen); }
        private static WebResourceResponse response(String mime, String body) {
            return new WebResourceResponse(mime, "UTF-8", 200, "OK",
                    Collections.singletonMap("Cache-Control", "no-store"),
                    new ByteArrayInputStream(body.getBytes(StandardCharsets.UTF_8)));
        }
        @Override public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest req) {
            Uri url = req.getUrl();
            if (req.isForMainFrame()) {
                pages.incrementAndGet();
                return response("text/html", "<!doctype html><title>Fixture</title>");
            }
            if ("GET".equals(req.getMethod()) && DouyinLists.allowed(url.toString())) {
                if (url.toString().equals(FOLDERS)) {
                    return response("application/json", """
                        {"status_code":0,"collects_list":[{"collects_id":7312345678901234567,"collects_name":"旅行 🏕️"}]}
                        """);
                }
                if (url.toString().equals(HISTORY)) {
                    return response("application/json", """
                        {"status_code":0,"aweme_list":[{"aweme_id":"7312345678901234569","desc":"雨后"}],"max_cursor":7134567890123456789}
                        """);
                }
                String cursor = url.getQueryParameter("cursor");
                if ("3".equals(cursor) || "4".equals(cursor)) {
                    ("3".equals(cursor) ? oldTab : newTab).countDown();
                    try {
                        if (!resumeTabs.await(6, TimeUnit.SECONDS)) return response("text/html", "expired");
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                    return response("application/json", "{\"status_code\":0,\"cursor\":" + cursor + "}");
                }
                if ("1".equals(cursor)) {
                    held.countDown();
                    try {
                        if (!release.await(6, TimeUnit.SECONDS)) return response("text/html", "expired");
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                    return response("application/json", "{\"status_code\":8}");
                }
            }
            return response("text/html", "<html>not a list</html>");
        }
    }

    String run(boolean live) throws Exception {
        Intent launch = new Intent(test.getTargetContext(), MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        MainActivity screen = (MainActivity) test.startActivitySync(launch);
        Fixture lists = new Fixture(screen);
        ExecutorService pool = Executors.newFixedThreadPool(2);
        try {
            for (String bad : new String[]{FOLDERS.replace("https:", "http:"),
                    FOLDERS.replace("douyin.com", "douyin.com.invalid"),
                    FOLDERS.replace("www.", "other@www."), FOLDERS.replace("com/", "com:8888/"),
                    FOLDERS.replace("collects/list", "history/clear"), FOLDERS + "#x",
                    FOLDERS.replace("collects/list", "collects/list/../write")}) {
                check(!DouyinLists.allowed(bad), "unexpected origin or path accepted");
            }
            Future<String> history = pool.submit(() -> lists.read(HISTORY, AGENT));
            Future<String> folders = pool.submit(() -> lists.read(FOLDERS, AGENT));
            String first = folders.get(24, TimeUnit.SECONDS);
            check(first.contains("7312345678901234567") && first.contains("旅行 🏕️"), "folder precision or UTF-8 lost");
            check(history.get().contains("7134567890123456789"), "cursor lost or overlapping tab response");
            check(lists.pages.get() == 1, "concurrent reads created more than one page");
            try {
                lists.read(FOLDERS.replace("cursor=0", "cursor=2"), AGENT);
                throw new AssertionError("HTML treated as an empty list");
            } catch (java.io.IOException expected) {
                check(!expected.getMessage().contains("html"), "private response escaped");
            }
            check(first.equals(lists.read(FOLDERS, AGENT)), "retry failed");
            Future<String> old = pool.submit(() -> lists.read(FOLDERS.replace("cursor=0", "cursor=3"), AGENT));
            check(lists.oldTab.await(4, TimeUnit.SECONDS), "older tab did not launch");
            Future<String> next = pool.submit(() -> lists.read(FOLDERS.replace("cursor=0", "cursor=4"), AGENT));
            check(lists.newTab.await(4, TimeUnit.SECONDS), "current tab did not launch");
            check(old.cancel(true), "failed to interrupt old worker");
            pool.submit(() -> {}).get(3, TimeUnit.SECONDS); // the cancelled worker has unwound
            test.waitForIdleSync();
            lists.resumeTabs.countDown();
            check(next.get(4, TimeUnit.SECONDS).contains("\"cursor\":4"), "old worker cancelled current tab");
            Future<String> pending = pool.submit(() -> lists.read(FOLDERS.replace("cursor=0", "cursor=1"), AGENT));
            check(lists.held.await(5, TimeUnit.SECONDS), "request never reached the browser");
            test.runOnMainSync(lists::close);
            lists.release.countDown();
            try {
                pending.get(2, TimeUnit.SECONDS);
                throw new AssertionError("late result survived logout");
            } catch (java.util.concurrent.ExecutionException expected) {
                check(expected.getCause() != null, "missing cancellation reason");
            }
            check(first.equals(lists.read(FOLDERS, AGENT)) && lists.pages.get() == 2, "page was not recreated");
            test.runOnMainSync(lists::close);
            String result = "PASS: origin, list paths, WebView concurrency, 64-bit IDs, retry and logout";
            if (live) {
                String cookies = CookieManager.getInstance().getCookie("https://www.douyin.com/");
                check(cookies == null || !(cookies.contains("sessionid") || cookies.contains("sid_tt=")),
                        "dedicated signed-out emulator required");
                for (String url : new String[]{FOLDERS, HISTORY}) {
                    JSONObject args = new JSONObject().put("url", url).put("desktopAgent", AGENT);
                    JSONObject reply = new JSONObject(KingBox.from(screen).invoke("douyinList", args.toString()));
                    check(reply.optBoolean("ok"), "no guest response for " + Uri.parse(url).getPath()
                            + " (" + reply.optString("error") + ")");
                    JSONObject status = new JSONObject(reply.getString("data"));
                    check(status.has("status_code"), "missing guest status");
                    result += " " + Uri.parse(url).getPath() + "=" + status.getInt("status_code");
                }
            }
            return result;
        } finally {
            lists.resumeTabs.countDown();
            lists.release.countDown();
            pool.shutdownNow();
            test.runOnMainSync(() -> { lists.close(); screen.finish(); });
        }
    }
}
