package com.kingbox.app;

/** Replays irregular render and loading callbacks without sleeping or requiring a device. */
final class LaunchChecks {
    private static void check(boolean ok, String reason) {
        if (!ok) throw new AssertionError(reason);
    }

    static void run() {
        checkFraming();
        check("KingBox".equals(LaunchTiming.WORD), "Original wordmark missing");
        for (int hz : new int[]{30, 60, 90, 120, 144}) {
            int fast = replay(220, hz);
            int slow = replay(1100, hz);
            check(fast < slow, "Reveal did not adapt at " + hz + " Hz");
            LaunchTiming raster = new LaunchTiming(1450, hz);
            raster.progress(60);
            for (int n = 0; n <= 8; n++) {
                raster.advance(Math.round(n * 1000f / hz));
                if (n > 0 && n < 7) {
                    check(raster.glyph(n - 1) > 0 && raster.glyph(n) == 0,
                            "Paint progress skipped or stalled a letter at " + hz + " Hz");
                }
            }
            check(raster.complete(), "Paused mid-word before first paint at " + hz + " Hz");
        }
        LaunchTiming cached = new LaunchTiming(1300, 60);
        cached.progress(100);
        cached.advance(95);
        check(cached.glyph(0) > 0 && cached.glyph(1) == 0, "Cached load skipped a letter");
        cached.progress(10);
        for (int i = 1; i < 9; i++) cached.advance(95 + 17L * i);
        check(cached.complete(), "Cached load did not accelerate");
        LaunchTiming idle = new LaunchTiming(510, 60);
        for (int i = 0; i < 60; i++) idle.advance(17L * i);
        check(idle.complete() && !idle.needsFrame(), "Stalled boot spins animation frames");
        idle.progress(100);
        check(idle.needsFrame(), "Late progress did not restart the focus change");
        for (int i = 0; i < 60; i++) idle.advance(1200 + i * 17L);
        check(!idle.needsFrame() && idle.focus() < .15f && idle.wordOpacity() == 1,
                "A slow engine should leave the cover sharp");
        check(idle.sample(210) == 210 && idle.sample(3000) < 1450, "Outlier handling");
        for (int hz : new int[]{30, 60, 90, 120, 144}) {
            for (int ready : new int[]{0, 40, 100, 230, 500, 2300}) checkHandoff(ready, hz);
        }
    }

    private static void checkFraming() {
        LaunchFraming day = new LaunchFraming(false), night = new LaunchFraming(true);
        for (int[] size : new int[][]{{841,1870},{1080,2340},{1280,2800},{720,1280},{1080,2520},
                {1536,2048},{2340,1080}}) {
            int w = size[0], h = size[1];
            for (boolean fill : new boolean[]{true, false}) {
                day.fit(w, h, fill);
                night.fit(w, h, fill);
                check(day.left == night.left && day.right == night.right, "Changed cloud width");
                if (fill) check(day.left < .01f && day.right > w - .01f, "Uncovered side");
                check(day.mesh[1] <= 0 && day.mesh[day.mesh.length - 1] >= h, "Uncovered top or bottom");
                check(night.mesh == null, "Night painting must retain its original framing");
                float ny = (night.bottom - night.top) / 1870;
                check(Math.abs(dayY(day, 423) - (night.top + 367 * ny)) < .01f, "Cloud height");
                check(Math.abs(dayY(day, 1350) - (night.top + 1393 * ny)) < .01f, "Sea level");
                check(Math.abs(dayY(day, 1240) - (night.top + 1290 * ny)) < .01f, "Light shafts");
            }
        }
    }

    private static float dayY(LaunchFraming frame, int sourceY) {
        float row = LaunchFraming.ROWS * sourceY / 1870f;
        int start = (int) row * 4 + 1;
        return frame.mesh[start] + (row - (int) row) * (frame.mesh[start + 4] - frame.mesh[start]);
    }

    private static void checkHandoff(int ready, int hz) {
        LaunchTiming timing = new LaunchTiming(850, hz);
        for (int frame = 0; frame * 1000f / hz < ready; frame++)
            timing.advance(Math.round(frame * 1000f / hz));
        timing.handoff(ready);
        boolean seen = false;
        float last = 1;
        for (int frame = 0; frame < hz; frame++) {
            int elapsed = Math.round(frame * 1000f / hz);
            timing.advance(ready + elapsed + (frame >= 3 ? 100 : 0));
            if (timing.complete() && timing.wordOpacity() == 1) seen = true;
            check(seen || timing.wordOpacity() == 1, "Word faded while incomplete");
            check(timing.artOpacity() <= last, "Cover reversed direction");
            if (frame == 1) check(timing.artOpacity() < 1, "Held home for animation");
            last = timing.artOpacity();
            if (!timing.needsFrame()) break;
        }
        check(seen && !timing.needsFrame() && last == 0 && timing.wordOpacity() == 0,
                "Incomplete or stalled handoff");
    }

    private static int replay(int load, int hz) {
        LaunchTiming clock = new LaunchTiming(load, hz);
        float[] previous = new float[LaunchTiming.WORD.length()];
        int firstComplete = -1;
        int onset = 0;
        for (int frame = 0; frame <= Math.ceil(load * hz / 1000f) + 1; frame++) {
            int ms = Math.round(frame * 1000f / hz);
            clock.progress(100 * ms / load);
            if (frame == 2) clock.progress(-1);
            clock.advance(ms);
            int started = 0;
            for (int i = 0; i < previous.length; i++) {
                float visible = clock.glyph(i);
                check(visible >= previous[i] && visible <= 1, "Letter disappeared or overshot");
                if (visible > 0) check(started++ == i, "Out of order reveal");
                previous[i] = visible;
            }
            check(started - onset <= 1, "Multiple letters appeared on the same frame");
            onset = started;
            if (firstComplete < 0 && clock.complete()) firstComplete = ms;
            if (!clock.complete()) check(clock.focus() == 0, "Partial word defocused");
        }
        check(onset == 7 && firstComplete >= 0 && firstComplete <= Math.max(load, Math.ceil(8000f / hz)),
                "Incomplete wordmark for " + load + "ms at " + hz + "Hz, completed at " + firstComplete);
        return firstComplete;
    }

    public static void main(String[] args) {
        run();
        System.out.println("PASS: 14 day/night framings, 10 load/refresh combinations, 30 handoffs, cached and stalled boot, sample bounds");
    }
}
