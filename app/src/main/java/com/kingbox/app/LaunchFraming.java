package com.kingbox.app;

/** The two paintings share a horizontal composition. Register their vertical
 * landmarks in the night painting's coordinate space before cropping to screen.
 * Preview, full resolution and diffusion all use the same destination. */
final class LaunchFraming {
    private static final float WIDTH = 841, HEIGHT = 1870;
    // In the source paintings the feet end near the two-thirds line. The
    // cloud needs more height, but the water and sailboat must stay in place.
    private static final float DAY_CROWN = 423, DAY_FEET = 1240, DAY_HORIZON = 1350;
    private static final float NIGHT_CROWN = 367, NIGHT_FEET = 1290, NIGHT_HORIZON = 1393;
    private static final float CLOUD_SCALE = (NIGHT_FEET - NIGHT_CROWN) / (DAY_FEET - DAY_CROWN);
    static final int ROWS = 3;
    private static final float JOIN = HEIGHT * 2 / ROWS;
    private static final float MAPPED_JOIN = NIGHT_FEET + (JOIN - DAY_FEET) * CLOUD_SCALE;
    private static final float SEA_SCALE = (NIGHT_HORIZON - MAPPED_JOIN) / (DAY_HORIZON - JOIN);
    final float[] mesh;
    float left, top, right, bottom;

    LaunchFraming(boolean night) {
        mesh = night ? null : new float[(ROWS + 1) * 4];
    }

    void fit(int w, int h, boolean fill) {
        float scale = fill ? Math.max(w / WIDTH, h / HEIGHT) : h / HEIGHT;
        float width = fill ? Math.max(w, WIDTH * scale) : WIDTH * scale;
        float height = Math.max(h, HEIGHT * scale);
        left = (w - width) * .5f;
        right = left + width;
        top = (h - height) * .72f;
        bottom = top + height;
        if (mesh != null) {
            for (int row = 0; row <= ROWS; ++row) {
                float y = HEIGHT * row / ROWS;
                float aligned = y <= JOIN ? NIGHT_CROWN + (y - DAY_CROWN) * CLOUD_SCALE
                        : NIGHT_HORIZON + (y - DAY_HORIZON) * SEA_SCALE;
                int i = row * 4;
                mesh[i] = left;
                mesh[i + 2] = right;
                mesh[i + 1] = mesh[i + 3] = top + aligned * scale;
            }
        }
    }
}
