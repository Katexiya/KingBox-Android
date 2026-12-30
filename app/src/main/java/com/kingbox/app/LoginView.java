package com.kingbox.app;

import android.content.Intent;
import android.graphics.drawable.GradientDrawable;
import android.graphics.Typeface;
import android.net.Uri;
import android.view.Gravity;
import android.webkit.CookieManager;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.ScrollView;
import android.widget.Toast;

/** Isolated official website. No ports or JavascriptInterface. */
final class LoginView extends LinearLayout {
    private final WebView page;
    private final ProgressBar progress;
    private final LinearLayout offline;
    private static final String HOME = "https://www.douyin.com/";
    private static final String FEATURED = HOME + "jingxuan";
    private final String direct;
    private String entry;
    private boolean awaitingHome;
    private final float density;
    private final TextView status;
    private final ScrollView options;
    private final Button help;
    private boolean retry;

    LoginView(MainActivity activity, String home, String url, String desktopAgent, boolean night) {
        super(activity);
        if (!HOME.equals(home) || !(HOME + "user/self").equals(url)) {
            throw new SecurityException("不支持的登录站点");
        }
        entry = home;
        direct = url;
        density = getResources().getDisplayMetrics().density;
        setOrientation(VERTICAL);
        int ink = night ? 0xfff4f8ff : 0xff142031;
        int action = night ? 0xffa9ceff : 0xff195dc5;
        int muted = night ? 0xffbdcad8 : 0xff526178;
        setBackground(new GradientDrawable(GradientDrawable.Orientation.TL_BR, night
                ? new int[]{0xff0f151f,0xff13202c} : new int[]{0xffeef6fb,0xffedf8f7}));

        LinearLayout toolbar = new LinearLayout(activity);
        toolbar.setGravity(Gravity.CENTER_VERTICAL);
        toolbar.setPadding(dp(6),dp(4),dp(10),0);
        toolbar.addView(control("返回", ink, v -> activity.onBackPressed()));
        TextView title = label("抖音登录", 15, ink);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        toolbar.addView(title, new LayoutParams(0, -2, 1));
        Button check = control("检查登录", night ? 0xff102034 : 0xffffffff, v -> activity.checkLogin());
        GradientDrawable pill = new GradientDrawable();
        pill.setColor(action);
        pill.setCornerRadius(dp(24));
        check.setBackground(pill);
        check.setPadding(dp(12),0,dp(12),0);
        toolbar.addView(check);
        addView(toolbar, new LayoutParams(-1, -2));
        options = new ScrollView(activity);
        LinearLayout hintBar = new LinearLayout(activity);
        hintBar.setGravity(Gravity.CENTER_VERTICAL);
        hintBar.setPadding(dp(16),0,dp(8),0);
        status = label("先登录本机抖音，再用同一手机号登录", 12, muted);
        status.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        status.setAccessibilityLiveRegion(ACCESSIBILITY_LIVE_REGION_POLITE);
        hintBar.addView(status, new LayoutParams(0, -2, 1));
        help = control("登录帮助", action, v -> showOptions(options.getVisibility() != VISIBLE));
        help.setTextSize(13);
        hintBar.addView(help);
        addView(hintBar, new LayoutParams(-1, -2));

        LinearLayout choices = new LinearLayout(activity);
        choices.setOrientation(VERTICAL);
        choices.setPadding(dp(22),dp(12),dp(22),dp(16));
        TextView heading = label("登录遇到问题？", 17, ink);
        heading.setTypeface(Typeface.DEFAULT_BOLD);
        heading.setGravity(Gravity.START);
        choices.addView(heading);
        TextView explanation = label("未弹出登录框时，点抖音页面左侧的「我的」。\n如需身份验证，请按抖音提示操作。", 14, muted);
        explanation.setGravity(Gravity.START);
        explanation.setLineSpacing(dp(4),1);
        explanation.setPadding(0,dp(8),0,dp(10));
        choices.addView(explanation);
        Button restart = control("重选登录方式", night ? 0xff102034 : 0xffffffff, v -> restart());
        GradientDrawable primary = new GradientDrawable();
        primary.setColor(action);
        primary.setCornerRadius(dp(14));
        restart.setBackground(primary);
        choices.addView(restart, new LayoutParams(-1, -2));
        TextView guest = label("还没登录抖音？先打开本机抖音登录，再回到 KingBox。", 13, muted);
        guest.setGravity(Gravity.START);
        guest.setPadding(0,dp(20),0,0);
        choices.addView(guest);
        choices.addView(control("打开抖音", action, v -> activity.openLocalDouyin()), new LayoutParams(-1, -2));
        options.addView(choices);
        options.setVisibility(GONE);
        addView(options, new LayoutParams(-1, 0, 1));
        progress = new ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal);
        progress.setMax(100);
        addView(progress, new LayoutParams(-1, dp(2)));

        offline = new LinearLayout(activity);
        offline.setGravity(Gravity.CENTER);
        offline.setOrientation(VERTICAL);
        offline.addView(label("暂时连不上抖音", 16, ink));
        offline.addView(control("重新加载", action, v -> load()));
        addView(offline, new LayoutParams(-1, 0, 1));

        page = new WebView(activity);
        addView(page, new LayoutParams(-1, 0, 1));
        WebSettings settings = page.getSettings();
        settings.setAllowContentAccess(false);
        settings.setAllowFileAccess(false);
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setSupportMultipleWindows(false);
        settings.setBuiltInZoomControls(true);
        settings.setDisplayZoomControls(false);
        // Same desktop layout as the original home-page flow. The mobile
        // landing page only offers installation on some WebView versions.
        settings.setUserAgentString(desktopAgent);
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(page, false);
        page.setWebChromeClient(new WebChromeClient() {
            @Override public void onProgressChanged(WebView view, int pct) {
                progress.setProgress(pct);
                progress.setVisibility(pct == 100 ? INVISIBLE : VISIBLE);
            }
        });
        page.setWebViewClient(new WebViewClient() {
            // The home page switches to /jingxuan via the History API before
            // onPageFinished. Do not mistake a SPA route change for a new load.
            @Override public void doUpdateVisitedHistory(WebView view, String url, boolean reload) {
                if (FEATURED.equals(url)) openMyPage(view);
            }
            @Override public void onPageFinished(WebView view, String url) {
                if (HOME.equals(url) || FEATURED.equals(url)) openMyPage(view);
            }
            private void openMyPage(WebView view) {
                String current = view.getUrl();
                if (!awaitingHome || retry || !(HOME.equals(current) || FEATURED.equals(current))) return;
                awaitingHome = false;
                activity.appLoginPageReady();
                // Just the public "我的" navigation. No page data is returned.
                view.evaluateJavascript(OPEN_MY_PAGE, null);
            }
            @Override public void onReceivedError(WebView view, WebResourceRequest request,
                                                 android.webkit.WebResourceError error) {
                if (request.isForMainFrame()) showRetry();
            }
            @Override public void onReceivedHttpError(WebView view, WebResourceRequest request,
                                                     WebResourceResponse error) {
                if (request.isForMainFrame() && error.getStatusCode() >= 400) showRetry();
            }
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri target = request.getUrl();
                if (KingBox.loginUri(target)) return false;
                String scheme = target.getScheme();
                String source = view.getUrl();
                if (request.hasGesture() && request.isForMainFrame() &&
                        source != null && KingBox.loginUri(Uri.parse(source)) &&
                        ("snssdk1128".equals(scheme) || "snssdk2329".equals(scheme))) {
                    String app = "snssdk1128".equals(scheme) ?
                            "com.ss.android.ugc.aweme" : "com.ss.android.ugc.aweme.lite";
                    try {
                        activity.startActivity(new Intent(Intent.ACTION_VIEW, target).setPackage(app));
                    } catch (RuntimeException e) {
                        Toast.makeText(activity, "未能打开抖音，请使用网页登录", Toast.LENGTH_SHORT).show();
                    }
                }
                return true;
            }
        });
        load();
    }

    // One short-lived shortcut per home page load. The site owns the entire
    // dialog, including consent, choice of method and any account checks.
    static final String OPEN_MY_PAGE = """
        (() => {
          const onHome = () => location.href === 'https://www.douyin.com/' ||
                               location.href === 'https://www.douyin.com/jingxuan';
          if (!onHome() || window !== top) return;
          if (navigator.userActivation?.hasBeenActive) return;
          let remaining = 12;
          let timer;
          function stop() {
            clearTimeout(timer);
            for (const event of ['pointerdown','keydown','pagehide','visibilitychange'])
              document.removeEventListener(event, stop, true);
          }
          function navigate() {
            if (!onHome() || document.hidden ||
                document.querySelector('[role="dialog"], [aria-modal="true"], .douyin_login_new_class, input[type="tel"], input[type="password"]')) return stop();
            const items = document.querySelectorAll(
              'a[href^="/user/self"], a[href="https://www.douyin.com/user/self"], nav a, ' +
              ':is(nav, [role="navigation"], [data-e2e*="nav"], [data-e2e*="tab"]) :is(span,div)');
            for (const item of Array.from(items).reverse()) {
              if (item.textContent.trim() !== '我的' || !item.getClientRects().length ||
                  item.closest('form, [role="dialog"], [aria-hidden="true"]')) continue;
              const link = item.closest('a[href]');
              if (link && (link.origin !== location.origin || link.pathname !== '/user/self')) continue;
              const rect = item.getBoundingClientRect();
              const at = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
              if (!at || !(link || item).contains(at)) continue;
              stop();
              item.click();
              return;
            }
            if (--remaining === 0) return stop();
            timer = setTimeout(navigate, 400);
          }
          for (const event of ['pointerdown','keydown','pagehide','visibilitychange'])
            document.addEventListener(event, stop, true);
          navigate();
        })()
        """;

    private int dp(int value) { return Math.round(value * density); }
    private TextView label(String text, int size, int color) {
        TextView view = new TextView(getContext());
        view.setText(text);
        view.setTextSize(size);
        view.setTextColor(color);
        view.setGravity(Gravity.CENTER);
        return view;
    }
    private Button control(String text, int color, OnClickListener action) {
        Button button = new Button(getContext(), null, android.R.attr.borderlessButtonStyle);
        button.setText(text);
        button.setTextSize(14);
        button.setTextColor(color);
        button.setMinHeight(dp(48));
        button.setMinimumWidth(dp(60));
        button.setOnClickListener(action);
        return button;
    }
    // Preserve the provider's verification screen until the user explicitly
    // asks to restart. Never access form values or automate verification.
    private void showOptions(boolean visible) {
        options.setVisibility(visible ? VISIBLE : GONE);
        help.setText(visible ? "继续验证" : "登录帮助");
        if (visible) {
            options.scrollTo(0, 0);
            page.clearFocus();
            android.view.inputmethod.InputMethodManager keyboard = getContext().getSystemService(android.view.inputmethod.InputMethodManager.class);
            if (keyboard != null) keyboard.hideSoftInputFromWindow(getWindowToken(), 0);
        }
        displayPage();
    }
    boolean backToVerification() {
        if (options.getVisibility() != VISIBLE) return false;
        showOptions(false);
        return true;
    }
    private void restart() {
        showOptions(false);
        hint("可在抖音页面选择密码登录");
        page.stopLoading();
        entry = direct;
        load();
    }
    private void displayPage() {
        boolean form = options.getVisibility() != VISIBLE;
        offline.setVisibility(form && retry ? VISIBLE : GONE);
        page.setVisibility(form && !retry ? VISIBLE : GONE);
    }
    private void load() {
        awaitingHome = HOME.equals(entry);
        retry = false;
        displayPage();
        page.loadUrl(entry);
    }
    private void showRetry() {
        awaitingHome = false;
        retry = true;
        displayPage();
        progress.setVisibility(INVISIBLE);
    }
    void hint(String message) { status.setText(message); }
    void pausePage() { page.onPause(); }
    void resumePage() { page.onResume(); }
    void close() {
        awaitingHome = false;
        page.stopLoading();
        page.setWebChromeClient(null);
        page.setWebViewClient(new WebViewClient());
        removeView(page);
        page.destroy();
    }
}
