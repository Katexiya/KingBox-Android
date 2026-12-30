package com.kingbox.app;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Shader;
import android.widget.FrameLayout;
import org.json.JSONArray;
import org.json.JSONException;

/** Continue the WebView's own colour stops through the two side insets.
 * The solid background already covers the bottom inset in portrait. */
final class WindowFrame extends FrameLayout {
    private final Paint edge = new Paint();
    private int[] colors = new int[0];
    private float[] positions = new float[0];
    private int shaderHeight;

    WindowFrame(Context context) {
        super(context);
        setWillNotDraw(false);
    }

    void setSideGradient(JSONArray stops) throws JSONException {
        int count = stops.length();
        if (count == 1 || count > 32) throw new JSONException("Invalid gradient");
        int[] rgb = new int[count];
        float[] at = new float[count];
        for (int i = 0; i < count; i++) {
            JSONArray stop = stops.getJSONArray(i);
            rgb[i] = Color.parseColor(stop.getString(0));
            at[i] = (float) stop.getDouble(1);
            if (!(at[i] >= 0 && at[i] <= 1) || (i > 0 && at[i] <= at[i-1]))
                throw new JSONException("Invalid gradient position");
        }
        colors = rgb;
        positions = at;
        shaderHeight = 0;
        invalidate();
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        int left = getPaddingLeft(), right = getPaddingRight(), h = getHeight() - getPaddingBottom();
        if (colors.length == 0 || (left == 0 && right == 0) || h <= 0) return;
        if (shaderHeight != h) {
            edge.setShader(new LinearGradient(0, 0, 0, h, colors, positions, Shader.TileMode.CLAMP));
            shaderHeight = h;
        }
        if (left > 0) canvas.drawRect(0, 0, left, h, edge);
        if (right > 0) canvas.drawRect(getWidth() - right, 0, getWidth(), h, edge);
    }
}
