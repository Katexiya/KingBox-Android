package com.kingbox.app;

import android.app.Instrumentation;
import android.content.Intent;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.WebView;
import org.json.JSONObject;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/** Local document tests and an opt-in guest test. No test bridge is shipped in the main APK. */
final class WebChecks {
    private static final String HOME = "https://appassets.androidplatform.net/assets/web/index.html";
    private final Instrumentation runner;
    private MainActivity screen;
    private WebView web;

    WebChecks(Instrumentation runner) { this.runner = runner; }

    private WebView find(View parent) {
        if (parent instanceof WebView) return (WebView) parent;
        if (parent instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) parent;
            for (int i = 0; i < group.getChildCount(); i++) {
                WebView match = find(group.getChildAt(i));
                if (match != null) return match;
            }
        }
        return null;
    }
    private String eval(String js) throws Exception {
        AtomicReference<String> result = new AtomicReference<>("");
        CountDownLatch callback = new CountDownLatch(1);
        runner.runOnMainSync(() -> {
            // WebView joins the hierarchy after the first cloud frame.
            if (web == null) web = find(screen.getWindow().getDecorView());
            if (web == null || !HOME.equals(web.getUrl())) {
                callback.countDown();
                return;
            }
            web.evaluateJavascript(js, s -> {
                result.set(s);
                callback.countDown();
            });
        });
        if (!callback.await(6, TimeUnit.SECONDS)) throw new AssertionError("WebView callback timed out");
        return result.get();
    }
    private void expect(String predicate, String failure) throws Exception {
        long limit = SystemClock.elapsedRealtime() + 12000;
        do {
            if ("true".equals(eval("!!(" + predicate + ")"))) return;
            SystemClock.sleep(80);
        } while (SystemClock.elapsedRealtime() < limit);
        throw new AssertionError(failure + " on " + eval("document.body.dataset.screen"));
    }
    private void click(String selector) throws Exception {
        String ok = eval("(() => {const el=document.querySelector(" + JSONObject.quote(selector)
                + ");if(!el||!el.offsetWidth||el.disabled||el.closest('[inert]')) return false;el.click();return true})()");
        if (!"true".equals(ok)) throw new AssertionError("Unavailable control " + selector);
    }
    private void page(String name) throws Exception {
        expect("document.body.dataset.screen===" + JSONObject.quote(name)
                + " && document.querySelectorAll('.page.on').length===1"
                + " && document.querySelector('.page.on').dataset.page===" + JSONObject.quote(name)
                + " && !document.querySelector('#overlay.on') && !document.querySelector('#pages').inert",
                "Not on " + name);
    }
    private void backTo(String name) throws Exception {
        runner.runOnMainSync(screen::onBackPressed);
        page(name);
    }
    private void tab(String name) throws Exception {
        click("[data-go=" + name + "]");
        page(name);
        expect("document.querySelectorAll('.nav.on').length===1 && document.querySelector('.nav.on').dataset.go==="
                + JSONObject.quote(name), "Bottom tab does not match the page");
        expect("(()=>{const all=[...document.querySelectorAll('.nav')];"
                + "return all.every(b=>b.innerText.trim()===''&&b.getAttribute('aria-label')"
                + "&&b.offsetHeight>=44&&Math.abs(b.offsetWidth-all[0].offsetWidth)<=1)"
                + "&&Number(document.querySelector('.tabbar').style.getPropertyValue('--slot'))"
                + "===all.findIndex(b=>b.classList.contains('on'))})()", "Navigation changed size or showed a label");
    }
    private void assertRail() throws Exception {
        expect("document.documentElement.dataset.night===localStorage.getItem('kb.ui.night')",
                "Stored and visible theme disagree");
        expect("(()=>{const d=document.documentElement.dataset.night==='1';"
                + "const rgb=getComputedStyle(document.querySelector('.tabbar')).backgroundColor.match(/[0-9]+/g).slice(0,3).map(Number);"
                + "return rgb.every(x=>d?x<95:x>210)})()", "Dock background did not match the current mode");
        expect("(()=>{const css=getComputedStyle(document.body),color=k=>css.getPropertyValue(k).trim();"
                + "if(document.documentElement.dataset.night==='1')return color('--bar-bottom')===color('--bg');"
                + "return color('--bar-top')==='#accdec'&&color('--bar-bottom')==='#fbdbb5'"
                + "&&css.backgroundImage.includes('linear-gradient')"
                + "&&getComputedStyle(document.querySelector('.sky'),'::after').backgroundImage===css.backgroundImage})()",
                "Home and artwork don't share the day gradient or night palette");
    }
    private void assertShareIcon() throws Exception {
        expect("(()=>{const b=document.getElementById('pShareBtn'),s=getComputedStyle(b),"
                + "r=b.getBoundingClientRect(),i=b.querySelector('.ico').getBoundingClientRect(),"
                + "l=document.querySelector('.p-top [data-action=closePlayer]').getBoundingClientRect(),"
                + "cx=x=>x.x+x.width/2,cy=x=>x.y+x.height/2;"
                + "return r.width>=48&&r.height>=48&&i.width>0&&Math.abs(cx(i)-cx(r))<.5"
                + "&&Math.abs(cy(i)-cy(l))<.5&&Math.abs(cx(i)+cx(l)-innerWidth)<1"
                + "&&s.backgroundColor==='rgba(0, 0, 0, 0)'&&s.boxShadow==='none'})()",
                "Player share icon is off-axis or has a visible button background");
    }
    private void fill(String field, String value) throws Exception {
        String ok = eval("(() => {const el=document.getElementById(" + JSONObject.quote(field)
                + ");el.value=" + JSONObject.quote(value) + ";el.dispatchEvent(new Event('input',{bubbles:true}));return true})()");
        if (!"true".equals(ok)) throw new AssertionError("Unable to fill " + field);
    }
    // Explicit opt-in. Search public metadata, never start playback or downloads.
    private void checkCatalog() throws Exception {
        tab("music");
        fill("musicKw", "雨爱");
        click(".composer [data-action=doMusicAction]");
        expect("!document.querySelector('#overlay.on') && document.querySelector('#musicList .song[data-provider=kugou]')",
                "Search did not return Kugou results");
        eval("window.testRow=document.querySelector('#musicList .song[data-provider=kugou]')");
        click("#platChips [data-arg=kugou]");
        expect("document.querySelector('#platChips .on').dataset.arg==='kugou'"
                + " && testRow.isConnected && testRow.offsetWidth>0"
                + " && !document.querySelector('#musicList .song:not([hidden]):not([data-provider=kugou])')"
                + " && [...document.querySelectorAll('#musicList .song:not([hidden]) strong')].some(x=>x.textContent.includes('雨爱'))",
                "Kugou filter did not preserve the requested song");
        expect("!/(ConnectError|https?:|请求失败|[?&]keyword=)/i.test(document.body.innerText)",
                "Search exposed a technical diagnostic");
        String pick = "#musicList .song:not([hidden]) .choose";
        expect("document.querySelector('" + pick + "')", "No selectable catalog results");
        eval("window.testPick=document.querySelector('" + pick + "')");
        click(pick);
        expect("testPick.isConnected && testPick.getAttribute('aria-pressed')==='true'"
                + " && document.querySelector('#fabDl.on')", "Selecting a song recreated the results");
        click("#platChips [data-arg='']");
        expect("document.querySelector('#platChips .on').dataset.arg==='' && testRow.isConnected"
                + " && testPick.isConnected && testPick.getAttribute('aria-pressed')==='true'"
                + " && !document.querySelector('#musicList .song[hidden]')", "Changing filters lost checked songs");
        for (String source : new String[]{"kuwo", "qq", "netease"}) {
            click("#platChips [data-arg=" + source + "]");
            expect("document.querySelector('#platChips .on').dataset.arg==='" + source + "'"
                    + " && [...document.querySelectorAll('#musicList .song:not([hidden])[data-provider=" + source + "] strong')]"
                    + ".some(x=>x.textContent.includes('雨爱'))"
                    + " && !document.querySelector('#musicList .song:not([hidden]):not([data-provider=" + source + "])')"
                    + " && !/备用|可能不全|搜索联想|暂时连不上/.test(document.querySelector('#musicTip').innerText)"
                    + " && testPick.isConnected && testPick.getAttribute('aria-pressed')==='true'",
                    "Missing or mixed catalogue, warning or lost selection for " + source);
        }
        click("#platChips [data-arg='']");
        expect("testPick.offsetWidth>0 && testPick.getAttribute('aria-pressed')==='true'",
                "Returning from other providers lost the Kugou selection");
        click("#musicList [aria-pressed=true]");
        expect("testPick.getAttribute('aria-pressed')==='false' && !document.querySelector('#fabDl.on')",
                "Selection could not be cleared");
        click("[data-action=closeResults]");
        expect("!document.querySelector('#musicList .song')", "Stale results after going back");
        eval("delete window.testRow;delete window.testPick");
        tab("download");
    }
    // Opt in on a signed-out emulator. No account data, form values, QR data
    // or complete URLs ever enter the result.
    private WebView loginDocument(View view) {
        if (view instanceof LoginView) return find(view);
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                WebView target = loginDocument(group.getChildAt(i));
                if (target != null) return target;
            }
        }
        return null;
    }
    void checkGuestLogin() throws Exception {
        Intent launch = new Intent(runner.getTargetContext(), MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        screen = (MainActivity) runner.startActivitySync(launch);
        try {
            expectHome();
            page("download");
            expect("document.querySelector('#dyPlatformAction').textContent==='未登录'", "Requires a guest");
            click("#dyPlatform");
            expect("document.querySelector('#dyGuest').offsetHeight>0", "Guest panel unavailable");
            click("#dyGuest [data-action=dyLoginLocal]");
            long end = SystemClock.elapsedRealtime() + 22000;
            AtomicReference<String> last = new AtomicReference<>("no page");
            do {
                SystemClock.sleep(480);
                CountDownLatch result = new CountDownLatch(1);
                runner.runOnMainSync(() -> {
                    WebView target = loginDocument(screen.getWindow().getDecorView());
                    if (target == null || target.getUrl() == null ||
                            !target.getUrl().startsWith("https://www.douyin.com/")) {
                        result.countDown();
                        return;
                    }
                    target.evaluateJavascript("""
                            (() => {
                              if(location.origin!=='https://www.douyin.com') return 'other origin';
                              const sms=Array.from(document.querySelectorAll('span,button,div,a')).find(e=>{
                                if(e.children.length>2 || !e.offsetWidth || !['验证码登录','获取验证码'].includes(e.textContent.trim())) return false;
                                const r=e.getBoundingClientRect();
                                return e.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
                              });
                              if(sms) return true;
                              return false;
                            })()
                            """, value -> { last.set(value); result.countDown(); });
                });
                if (!result.await(3, TimeUnit.SECONDS)) throw new AssertionError("Page unresponsive");
                if ("true".equals(last.get())) return;
            } while (SystemClock.elapsedRealtime() < end);
            throw new AssertionError("Official SMS login option was not visible");
        } finally {
            runner.runOnMainSync(screen::finish);
        }
    }

    private void expectHome() throws Exception {
        web = null;
        expect("document.documentElement.classList.contains('mounted') && !document.getElementById('splash')"
                + " && document.querySelector('#topbar .brand').textContent.trim()==='KingBox'"
                + " && [...document.querySelectorAll('.nav')].length===3"
                + " && [...document.querySelectorAll('.nav')].every(b=>{const r=b.getBoundingClientRect();"
                + "return !b.disabled && b.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))})",
                "Home did not mount with a visible brand and responsive navigation");
    }

    void run(boolean liveCatalog) throws Exception {
        LaunchChecks.run();
        Intent launch = new Intent(runner.getTargetContext(), MainActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        screen = (MainActivity) runner.startActivitySync(launch);
        try {
            expectHome();
            page("download");
            runner.runOnMainSync(() -> {
                if (screen.getWindow().getStatusBarColor() != android.graphics.Color.TRANSPARENT)
                    throw new AssertionError("Status bar obscures the app");
                if (android.os.Build.VERSION.SDK_INT >= 29
                        && (screen.getWindow().isNavigationBarContrastEnforced()
                        || screen.getWindow().getNavigationBarColor() != android.graphics.Color.TRANSPARENT))
                    throw new AssertionError("System navigation scrim obscures the page gradient");
            });
            expect("parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--top'))>0"
                    + " && document.getElementById('topbar').getBoundingClientRect().top===0",
                    "Missing edge-to-edge inset");
            expect("Array.from(document.querySelectorAll('[data-go]'),b=>b.dataset.go).join(',')==='download,music,history'"
                    + " && document.querySelectorAll('.scene').length===3 && !document.querySelector('[data-page=tasks]')"
                    + " && document.querySelectorAll('.nav .ico').length===3 && !document.querySelector('.tabbar').textContent.trim()",
                    "Expected video, music and unified downloads icons");
            expect("document.querySelectorAll('.page.on .entry input').length===1", "Video input is not unified");
            expect("(()=>{const tabs=[...document.querySelectorAll('#platformTabs [data-plat]')];"
                    + "return tabs.map(t=>t.dataset.plat).join(',')==='bili,douyin' && tabs.every(t=>t.offsetHeight>=44)"
                    + "&&tabs[0].offsetTop===tabs[1].offsetTop && tabs[0].offsetLeft<tabs[1].offsetLeft"
                    + "&&getComputedStyle(document.querySelector('#platformTabs')).position==='sticky'})()",
                    "Both platform choices should share one pinned row");
            if ("true".equals(eval("document.querySelector('#dyPlatformAction').textContent==='未登录'"))) {
                click("#dyPlatform");
                expect("document.querySelector('#dyPlatform.on') && document.querySelector('#dyGuest').offsetHeight>0"
                        + "&&document.querySelector('#dyFeed').offsetHeight===0"
                        + "&&document.querySelector('#dyGuest [data-action=dyOpenApp]').offsetHeight>0"
                        + "&&document.querySelector('#dyGuest [data-action=dyLoginLocal]').offsetHeight>0"
                        + "&&document.querySelector('#biliPlatform').offsetHeight>0", "Guest sign-in choice unavailable");
                backTo("download");
                expect("!document.querySelector('.platform-panel.on')", "Back did not leave the guest panel");
            }
            assertRail();
            assertShareIcon();
            String width = eval("document.querySelector('.tabbar').offsetWidth");
            String night = eval("document.documentElement.dataset.night");
            click("#nightBtn");
            expect("document.documentElement.dataset.night!==" + night, "Theme did not switch");
            assertRail();
            assertShareIcon();
            expect("Array.from(document.querySelectorAll('.scene')).every(el=>getComputedStyle(el).backgroundImage.includes('-night-')===(document.documentElement.dataset.night==='1'))",
                    "Scene did not follow day/night switch");
            click("#nightBtn");
            expect("document.documentElement.dataset.night===" + night, "Theme did not restore");
            fill("videoInput", "https://invalid.example/not-a-video");
            click("[data-action=parseVideo]");
            expect("document.getElementById('videoNote').textContent.length>0", "No invalid input feedback");
            eval("document.activeElement.blur()");
            fill("videoInput", "");
            expect("!document.getElementById('videoNote').textContent", "Stale validation");
            tab("music");
            fill("musicKw", "https://music.163.com/playlist?id=12345");
            expect("document.getElementById('musicActionLabel').textContent==='导入歌单'", "Playlist not recognized");
            fill("musicKw", "示例");
            expect("document.getElementById('musicActionLabel').textContent==='搜索音乐'", "Search not restored");
            click("[data-action=musicPlatform][data-arg=qq]");
            expect("document.querySelector('#platChips .on').dataset.arg==='qq'", "Provider switch failed");
            click("[data-action=musicPlatform][data-arg='']");
            eval("document.querySelector('[data-action=favorites]').focus({preventScroll:true})");
            click("[data-action=favorites]");
            expect("document.querySelector('#favSheet.on') && document.querySelector('#pages').getAttribute('aria-hidden')==='true'",
                    "Favorites did not open above the page");
            backTo("music");
            expect("document.activeElement.matches('[data-action=favorites]')", "Opening control lost focus");
            tab("history");
            expect("document.querySelector('.page.on #histQuery').placeholder==='搜索下载记录' && document.querySelector('.page.on #taskList') && document.querySelector('.page.on #histList')",
                    "Live jobs and stored downloads should share the search box");
            click("#historyOverview [data-arg=run]");
            expect("document.querySelector('#taskTabs .on').dataset.tf==='run'", "Progress shortcut did not filter");
            expect("getComputedStyle(document.querySelector('.scene.history')).backgroundImage.includes('-tasks.svg')", "Progress filter lost the train illustration");
            click("[data-tf=issues]");
            expect("document.querySelector('#taskTabs .on').dataset.tf==='issues'", "Task filter failed");
            expect("getComputedStyle(document.querySelector('.scene.history')).backgroundImage.includes('-history.svg')", "Record filter lost the history illustration");
            click("[data-tf=all]");
            click(".path-shortcut");
            page("settings-save");
            expect("document.querySelector('#savePath').textContent.length>0", "Missing destination");
            backTo("history");
            fill("histQuery", "kb-missing-filter-0f8a");
            expect("document.querySelector('#histList [data-action=historyClearSearch]')", "History filter did not render");
            click("#histList [data-action=historyClearSearch]");
            expect("document.querySelector('#histQuery').value===''", "History search did not clear");
            click("#gearBtn");
            page("settings");
            expect("document.querySelector('#envBadge.ok')?.textContent==='通过'", "No verified environment badge");
            click("[data-arg=settings-env]");
            page("settings-env");
            expect("document.querySelectorAll('#envList .t-ok').length===2 && !document.getElementById('envRefresh').disabled",
                    "The checks and their summary disagree");
            click("#envRefresh");
            expect("document.querySelectorAll('#envList .t-ok').length===2 && !document.getElementById('envRefresh').disabled",
                    "Environment recheck failed");
            backTo("settings");
            expect("document.querySelector('#envBadge.ok')?.textContent==='通过'", "Verified result was lost");
            click("[data-arg=settings-ui]");
            page("settings-ui");
            expect("document.querySelectorAll('#uiStyleList button').length===8 && document.querySelectorAll('#uiStyleList [aria-pressed=true]').length===1",
                    "Missing theme or ambiguous active theme");
            expect("document.querySelectorAll('#uiArtList .art-choice').length===3"
                    + "&&document.querySelectorAll('#uiArtList [aria-pressed=true]').length===1", "Illustration choices");
            String art = eval("document.documentElement.dataset.art");
            for (String key : new String[]{"shore","press","silk"}) {
                click("#uiArtList [data-arg=" + key + "]");
                expect("localStorage.getItem('kb.ui.art')===" + JSONObject.quote(key)
                        + "&&getComputedStyle(document.querySelector('.scene.video')).backgroundImage.includes('"
                        + key + "-'+(document.documentElement.dataset.night==='1'?'night-':'')+'video.svg')", "Illustration not persisted or applied");
            }
            click("#uiArtList [data-arg=" + art + "]");
            expect("document.documentElement.dataset.art===" + art, "Illustration not restored");
            backTo("settings");
            backTo("history");
            tab("music");
            expect("document.querySelector('#musicKw').value==='示例'", "Cross-tab input lost");
            fill("musicKw", "");
            click("[data-action=playHistory]");
            expect("document.querySelector('#playHistSheet.on')!==null", "Play history sheet did not open");
            click("#playHistSheet [data-action=dismiss]");
            expect("document.querySelector('.tabbar').offsetWidth===" + width, "Tab bar width changed");
            tab("download");
            expect("!document.querySelector('.flow-out') && !document.querySelector('.flow-in')"
                    + "&&!document.querySelector('.page.on').inert", "Interrupted transition left stale layers");
            expect("document.querySelector('#notice').hidden", "Unexpected error notice");
            if (liveCatalog) checkCatalog();
        } finally {
            runner.runOnMainSync(screen::finish);
        }
    }
}
