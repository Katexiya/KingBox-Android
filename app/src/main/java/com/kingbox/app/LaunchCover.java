package com.kingbox.app;

import android.animation.ValueAnimator;
import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.AssetManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.Settings;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import java.io.IOException;
import java.io.InputStream;

/** A non-interactive decoration. Loading, focus and input never await this view. */
final class LaunchCover extends View {
    private static final String DURATION = "first_frame_to_ready_ms";
    private final SharedPreferences prefs;
    private final LaunchTiming timing;
    private final boolean motion;
    private final int paper;
    private final Paint art = new Paint(Paint.FILTER_BITMAP_FLAG);
    private final Paint type = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.SUBPIXEL_TEXT_FLAG);
    private final LaunchFraming foreground, backdrop;
    private final RectF bounds = new RectF();
    private final Drawable cube;
    private final float[] advances = new float[LaunchTiming.WORD.length()];
    private float wordWidth;
    private long firstFrame = -1;
    private Bitmap scene, soft;
    private enum Stage { PREVIEW, LOADING, CROSSFADE, RELEASED }
    private Stage stage = Stage.PREVIEW;

    LaunchCover(Context context, boolean night) {
        super(context);
        foreground = new LaunchFraming(night);
        backdrop = new LaunchFraming(night);
        prefs = context.getSharedPreferences("kb.splash", Context.MODE_PRIVATE);
        float hz = context.getSystemService(WindowManager.class).getDefaultDisplay().getRefreshRate();
        timing = new LaunchTiming(prefs.getLong(DURATION, LaunchTiming.FIRST_RUN_MS), hz);
        motion = Build.VERSION.SDK_INT >= 26 ? ValueAnimator.areAnimatorsEnabled()
                : Settings.Global.getFloat(context.getContentResolver(), Settings.Global.ANIMATOR_DURATION_SCALE, 1) > 0;
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        paper = night ? 0xff0b2035 : 0xffeae6d2;
        type.setColor(night ? 0xfff6dfb5 : 0xff304c4c);
        cube = context.getDrawable(R.drawable.launch_cube).mutate();
        cube.setTint(type.getColor());
        AssetManager assets = context.getAssets();
        type.setTypeface(Typeface.createFromAsset(assets, "launch/KingBox.ttf"));
        // A tiny copy of the selected painting is ready for the very first
        // traversal, including on a cold device with no bitmap cache.
        scene = BitmapFactory.decodeResource(getResources(), night
                ? R.drawable.launch_cloud_night : R.drawable.launch_cloud_day);
        if (scene == null) throw new IllegalStateException("Missing launch preview");
        Handler ui = new Handler(Looper.getMainLooper());
        // Decode the large artwork in parallel with WebView construction.
        String filename = night ? "launch/b-nocturne.webp" : "launch/c-silk.webp";
        new Thread(() -> {
            try (InputStream input = assets.open(filename)) {
                Bitmap picture = BitmapFactory.decodeStream(input);
                if (picture == null) throw new IOException("Unreadable " + filename);
                picture.prepareToDraw();
                Bitmap blur = motion ? diffusion(picture) : null;
                ui.post(() -> {
                    if (stage == Stage.PREVIEW || stage == Stage.LOADING) {
                        scene = picture;
                        soft = blur;
                        invalidate();
                    }
                });
            } catch (IOException | RuntimeException error) {
                Log.w("KingBox", "Launch artwork unavailable", error);
            }
        }, "KingBox-cover").start();
    }

    void exposed() {
        if (stage != Stage.PREVIEW) return;
        stage = Stage.LOADING;
        invalidate();
    }

    // A tiny mip level is enough to shift focus. Do not filter full-screen pixels each frame.
    private static Bitmap diffusion(Bitmap src) {
        Bitmap level = src;
        while (level.getWidth() > 32) {
            Bitmap next = Bitmap.createScaledBitmap(level, level.getWidth()/2, level.getHeight()/2, true);
            if (level != src) level.recycle();
            level = next;
        }
        return level;
    }

    void progress(int percent) {
        timing.progress(percent);
        if (stage == Stage.LOADING && motion) invalidate();
    }

    @Override protected void onSizeChanged(int width, int height, int oldW, int oldH) {
        // On wide windows keep the complete composition over a full-bleed backdrop.
        foreground.fit(width, height, width * 1.50f <= height);
        if (foreground.left > 0) backdrop.fit(width, height, true);
        float size = Math.min(Math.min(width, height) * .0575f, 33 * getResources().getDisplayMetrics().density);
        type.setTextSize(size);
        type.getTextWidths(LaunchTiming.WORD, advances);
        wordWidth = 0;
        for (float advance : advances) wordWidth += advance;
        wordWidth -= (advances.length - 1) * size * .038f;
        int side = Math.round(size * 1.16f);
        cube.setBounds(0, 0, side, side);
    }

    @Override protected void onDraw(Canvas canvas) {
        int w = getWidth(), h = getHeight();
        long now = getDrawingTime();
        if (stage != Stage.PREVIEW) {
            if (firstFrame < 0) firstFrame = now;
            if (motion) timing.advance(now - firstFrame);
        }
        float focus = motion && soft != null ? timing.focus() : 0;
        float opacity = timing.artOpacity();
        if (scene == null) {
            canvas.drawColor((paper & 0xffffff) | (Math.round(255 * opacity) << 24));
        } else if (opacity > 0) {
            if (foreground.left > 0)
                image(canvas, soft == null ? scene : soft, backdrop, Math.round(255 * opacity));
            // Composite two mip levels directly. The effective alpha of the
            // pair is exactly opacity, without an extra fullscreen layer.
            float diffuse = opacity * focus;
            if (diffuse < 1) image(canvas, scene, foreground, Math.round(255 * (opacity - diffuse) / (1 - diffuse)));
            if (soft != null && diffuse > 0) image(canvas, soft, foreground, Math.round(255 * diffuse));
        }
        if (stage == Stage.PREVIEW) return;
        float em = type.getTextSize(), gap = .25f * em, side = cube.getBounds().width();
        float y = Math.min(h * .90f, h - em);
        float x = (w - wordWidth - gap - side) / 2;
        int ink = Math.round(255 * timing.wordOpacity());
        canvas.save();
        canvas.translate(x, y - side * .5f);
        cube.setAlpha(ink);
        cube.draw(canvas);
        canvas.restore();
        x += side + gap;
        for (int i=0; i<advances.length; i++) {
            float reveal = motion ? timing.glyph(i) : 1f;
            type.setAlpha(Math.round(reveal * ink));
            canvas.drawText(LaunchTiming.WORD, i, i+1, x, y + em * (.33f + .25f * (1 - reveal)), type);
            x += advances[i] - .038f * em;
        }
        if (motion && timing.needsFrame()) postInvalidateOnAnimation();
        else if (stage == Stage.CROSSFADE) post(this::dispose);
    }

    private void image(Canvas canvas, Bitmap bitmap, LaunchFraming frame, int opacity) {
        art.setAlpha(opacity);
        if (frame.mesh == null) {
            bounds.set(frame.left, frame.top, frame.right, frame.bottom);
            canvas.drawBitmap(bitmap, null, bounds, art);
        } else {
            canvas.drawBitmapMesh(bitmap, 1, LaunchFraming.ROWS, frame.mesh, 0, null, 0, art);
        }
    }

    /** Called once by the actual ready event. No minimum display time and no input gate. */
    void handoff() {
        if (stage != Stage.LOADING) return;
        stage = Stage.CROSSFADE;
        long elapsed = firstFrame < 0 ? 0 : SystemClock.uptimeMillis() - firstFrame;
        if (elapsed > 0 && elapsed < 3000)
            prefs.edit().putLong(DURATION, timing.sample(elapsed)).apply();
        if (!motion) {
            dispose();
            return;
        }
        // Begin revealing the real page immediately. Input already goes to the WebView.
        timing.handoff(elapsed);
        invalidate();
    }

    void dispose() {
        if (stage == Stage.RELEASED) return;
        stage = Stage.RELEASED;
        if (getParent() instanceof ViewGroup) ((ViewGroup) getParent()).removeView(this);
        scene = null;
        soft = null;
    }
}
