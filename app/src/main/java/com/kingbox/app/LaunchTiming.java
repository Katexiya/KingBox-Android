package com.kingbox.app;

/** Render clock only. The engine and input never wait for this clock. */
final class LaunchTiming {
    static final String WORD = "KingBox";
    static final long FIRST_RUN_MS = 490;
    private static final int MIN_SAMPLE = 150, MAX_SAMPLE = 1450;
    private static final float REVEAL_PART = .53f, GLYPH_SPAN = 2f;
    private static final float SPAN = WORD.length() - 1 + GLYPH_SPAN;
    private static final float MAX_BLEND_MS = 310;
    private final long predicted;
    private final float frameMs;
    private float steps, page, focus;
    private long handoff = -1, fullWord = -1;
    private float duration, artOpacity = 1, wordOpacity = 1;

    LaunchTiming(long last, float hz) {
        predicted = Math.min(MAX_SAMPLE, Math.max(MIN_SAMPLE, last));
        frameMs = 1000f / Math.min(240f, Math.max(30f, hz));
    }

    void progress(int percent) {
        page = Math.max(page, Math.min(100, percent) * .01f);
    }

    // A document at 100% may still be loading application data. Keep the
    // illustration sharp until the home is actually drawable.
    private float previewFocus() {
        return .12f * clamp((page - .72f) / .28f);
    }

    void handoff(long elapsed) {
        handoff = elapsed;
        // Begin the blend now, even on a cache hit. The remaining letters
        // can use the first frames of the transition, never a blocking timer.
        duration = Math.max((SPAN - steps + GLYPH_SPAN) * frameMs,
                Math.min(MAX_BLEND_MS, elapsed * .52f));
    }

    void advance(long elapsed) {
        // Recover the nearest refresh tick from millisecond timestamps.
        // Do not expose a sliver of the first letter on the zero tick.
        int tick = Math.round(elapsed / frameMs);
        float time = tick * frameMs;
        float budget = Math.max(frameMs * SPAN, predicted * REVEAL_PART);
        // Use the same reveal fraction for measured and predicted progress.
        // The page can pause while the first compositor frame is built. The
        // word should already be whole by then, even after a slow last boot.
        float live = clamp(page / REVEAL_PART) * clamp(tick / SPAN);
        float target = handoff >= 0 ? SPAN : SPAN * Math.max(time / budget, live);
        steps = Math.min(SPAN, Math.min(steps + 1f, Math.max(steps, target)));
        if (complete() && fullWord < 0) fullWord = elapsed;
        if (handoff < 0) {
            if (complete()) focus = Math.min(previewFocus(), focus + .024f);
            return;
        }
        // One blend envelope for the artwork and an independent, shorter
        // envelope for the word. Even after a missed vsync the complete
        // wordmark gets a frame before its opacity decreases.
        float t = (elapsed - handoff) / duration;
        artOpacity = 1 - smooth(t);
        if (complete()) {
            focus = Math.max(focus, smooth(t / .55f));
            float afterWord = elapsed - Math.max(fullWord, handoff);
            wordOpacity = 1 - smooth(afterWord / (.52f * duration));
        }
    }

    private static float clamp(float x) { return Math.max(0, Math.min(1, x)); }
    private static float smooth(float x) {
        float u = clamp(x);
        return u * u * (3 - 2 * u);
    }

    float glyph(int index) {
        float x = clamp((steps - index) / GLYPH_SPAN);
        return 1 - (1 - x) * (1 - x) * (1 - x);
    }

    boolean complete() { return steps >= SPAN; }
    float focus() { return focus; }
    float artOpacity() { return artOpacity; }
    float wordOpacity() { return wordOpacity; }
    boolean needsFrame() {
        return handoff < 0 ? !complete() || focus < previewFocus() : artOpacity > 0 || wordOpacity > 0;
    }

    long sample(long elapsed) {
        long bounded = Math.min(MAX_SAMPLE, Math.max(MIN_SAMPLE, elapsed));
        // Adapt quickly to faster boots, cautiously to a single long boot.
        return bounded < predicted ? bounded : (predicted * 2 + bounded) / 3;
    }
}
