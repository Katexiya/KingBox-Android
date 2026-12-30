package com.kingbox.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.os.IBinder;

/** Android process priority and the visible download notification only. */
public final class DownloadService extends Service {
    private static final String CHANNEL = "kb.downloads";
    private static final int NOTIFICATION = 3201;
    static final String OPEN = "com.kingbox.app.OPEN_DOWNLOADS";
    private static int shown;

    static synchronized void update(Context app, int active) {
        if (active == shown) return;
        Intent intent = new Intent(app, DownloadService.class).putExtra("active", active);
        if (active <= 0) app.stopService(intent);
        else if (Build.VERSION.SDK_INT >= 26) app.startForegroundService(intent);
        else app.startService(intent);
        shown = active;
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent == null) {
            stopSelf(startId);
            return START_NOT_STICKY;
        }
        int count = intent.getIntExtra("active", 0);
        Notification.Builder notification;
        if (Build.VERSION.SDK_INT >= 26) {
            getSystemService(NotificationManager.class).createNotificationChannel(
                    new NotificationChannel(CHANNEL, "下载进度", NotificationManager.IMPORTANCE_LOW));
            notification = new Notification.Builder(this, CHANNEL);
        } else notification = new Notification.Builder(this);
        Intent open = new Intent(this, MainActivity.class).setAction(OPEN);
        startForeground(NOTIFICATION, notification
                .setSmallIcon(android.R.drawable.stat_sys_download)
                .setContentTitle("KingBox 正在下载")
                .setContentText(count + " 项任务 · 点击查看进度")
                .setOnlyAlertOnce(true).setOngoing(true)
                .setContentIntent(PendingIntent.getActivity(this, NOTIFICATION, open,
                        PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE))
                .build());
        return START_NOT_STICKY;
    }

    @Override public IBinder onBind(Intent intent) { return null; }
}
