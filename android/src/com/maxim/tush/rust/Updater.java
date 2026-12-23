package com.maxim.tush.rust;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.provider.Settings;
import android.content.pm.PackageInfo;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.os.Build;
import android.util.Log;
import android.widget.Toast;

import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.OutputStream;

/** Установка скачанного обновления через PackageInstaller-сессию.
 *  Вызывается из Rust по JNI. Как в Orbit/«Свече»: установщик MIUI
 *  зависал на обычном intent, сессия надёжнее. */
public final class Updater {
    private Updater() {}

    @SuppressWarnings("deprecation")
    private static long archiveVersion(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : (long) info.versionCode;
    }

    public static void install(final Activity activity, final String path) {
        new Thread(new Runnable() {
            @Override public void run() { prepare(activity, path); }
        }, "scroll-updater").start();
    }

    private static synchronized void prepare(final Activity activity, final String path) {
        try {
            if (!activity.getPackageManager().canRequestPackageInstalls()) {
                // Как в обычных версиях: само открываем системный экран
                // разрешения для Scroll (в MIUI пункта в настройках
                // приложения может не быть). Файл уже скачан, после
                // разрешения повторный тап ставит без скачивания.
                requestInstallPermission(activity);
                return;
            }
            File apk = new File(path).getCanonicalFile();
            File dir = activity.getFilesDir().getCanonicalFile();
            if (!new File(dir, "scroll-update.apk").equals(apk) || !apk.isFile()) {
                throw new java.io.IOException("missing private update file");
            }
            PackageManager pm = activity.getPackageManager();
            PackageInfo installed = pm.getPackageInfo(activity.getPackageName(), 0);
            PackageInfo candidate = pm.getPackageArchiveInfo(apk.getPath(), 0);
            if (candidate == null
                    || !activity.getPackageName().equals(candidate.packageName)
                    || archiveVersion(candidate) <= archiveVersion(installed)) {
                toast(activity, "Это не более новая версия Scroll. Установка не начата.");
                return;
            }
            PackageInstaller installer = pm.getPackageInstaller();
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
                    PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(activity.getPackageName());
            if (Build.VERSION.SDK_INT >= 31) {
                params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED);
            }
            int sessionId = installer.createSession(params);
            boolean committed = false;
            try (PackageInstaller.Session session = installer.openSession(sessionId)) {
                try (InputStream in = new FileInputStream(apk);
                     OutputStream out = session.openWrite("scroll.apk", 0, apk.length())) {
                    byte[] buf = new byte[65536];
                    int n;
                    while ((n = in.read(buf)) > 0) {
                        out.write(buf, 0, n);
                    }
                    session.fsync(out);
                }
                Intent intent = new Intent(activity, InstallReceiver.class);
                PendingIntent pending = PendingIntent.getBroadcast(
                        activity, sessionId, intent,
                        PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE);
                session.commit(pending.getIntentSender());
                committed = true;
            } finally {
                if (!committed) {
                    try { installer.abandonSession(sessionId); } catch (RuntimeException ignored) {}
                }
            }
            Log.i("Scroll", "update session committed: " + sessionId);
        } catch (Exception e) {
            Log.e("Scroll", "update install failed", e);
            toast(activity, "Не удалось подготовить обновление. Текущая версия не изменена.");
        }
    }

    /** Открыть экран «Установка из неизвестных источников» для Scroll. */
    private static void requestInstallPermission(final Activity activity) {
        activity.runOnUiThread(new Runnable() {
            @Override public void run() {
                Toast.makeText(activity,
                        "Разреши установку и нажми ещё раз",
                        Toast.LENGTH_LONG).show();
                Intent intent = new Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + activity.getPackageName()));
                try {
                    activity.startActivity(intent);
                    return;
                } catch (ActivityNotFoundException e) {
                    Log.w("Scroll", "unknown-sources screen missing", e);
                }
                // Запасной вариант: общий список приложений с этим
                // разрешением, без привязки к пакету.
                try {
                    activity.startActivity(new Intent(
                            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES));
                } catch (ActivityNotFoundException e) {
                    Log.w("Scroll", "unknown-sources list missing", e);
                    Toast.makeText(activity,
                            "Не удалось открыть настройки. Разреши установку "
                                    + "из Scroll вручную и нажми ещё раз.",
                            Toast.LENGTH_LONG).show();
                }
            }
        });
    }

    /** Поделиться ссылкой на тайтл/главу через системный выбор приложения. */
    public static void share(final Activity activity, final String title, final String text) {
        activity.runOnUiThread(new Runnable() {
            @Override public void run() {
                try {
                    Intent send = new Intent(Intent.ACTION_SEND);
                    send.setType("text/plain");
                    send.putExtra(Intent.EXTRA_SUBJECT, title);
                    send.putExtra(Intent.EXTRA_TEXT, text);
                    activity.startActivity(Intent.createChooser(send, "Поделиться"));
                } catch (RuntimeException e) {
                    Toast.makeText(activity, "Не удалось открыть «Поделиться».",
                            Toast.LENGTH_LONG).show();
                }
            }
        });
    }

    /** Открыть системный выбор файла для импорта (PickerActivity). */
    public static void pickFile(final Activity activity) {
        activity.runOnUiThread(new Runnable() {
            @Override public void run() {
                try {
                    activity.startActivity(new Intent(activity, PickerActivity.class));
                } catch (RuntimeException e) {
                    Toast.makeText(activity, "Не удалось открыть выбор файла.",
                            Toast.LENGTH_LONG).show();
                }
            }
        });
    }

    /** Тип сети для Wi-Fi-автозагрузки: wifi | mobile | none | unknown. */
    public static String networkType(final Activity activity) {
        try {
            ConnectivityManager cm = (ConnectivityManager)
                    activity.getSystemService(Context.CONNECTIVITY_SERVICE);
            if (cm == null) return "unknown";
            Network network = cm.getActiveNetwork();
            if (network == null) return "none";
            NetworkCapabilities caps = cm.getNetworkCapabilities(network);
            if (caps == null) return "unknown";
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                    || caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) {
                return "wifi";
            }
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) {
                return "mobile";
            }
            return "unknown";
        } catch (RuntimeException e) {
            return "unknown";
        }
    }

    /** Запросить разрешение на уведомления (Android 13+). */
    public static void requestNotifications(final Activity activity) {
        activity.runOnUiThread(new Runnable() {
            @Override public void run() {
                if (Build.VERSION.SDK_INT >= 33
                        && activity.checkSelfPermission("android.permission.POST_NOTIFICATIONS")
                                != PackageManager.PERMISSION_GRANTED) {
                    activity.requestPermissions(
                            new String[]{"android.permission.POST_NOTIFICATIONS"}, 71);
                }
            }
        });
    }

    /** Уведомление о новых главах; тап открывает Scroll. */
    public static void notifyNew(final Activity activity, final String title,
                                 final String text, final String idText) {
        try {
            if (Build.VERSION.SDK_INT >= 33
                    && activity.checkSelfPermission("android.permission.POST_NOTIFICATIONS")
                            != PackageManager.PERMISSION_GRANTED) {
                return;
            }
            NotificationManager nm = (NotificationManager)
                    activity.getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm == null) return;
            if (Build.VERSION.SDK_INT >= 26) {
                NotificationChannel channel = new NotificationChannel(
                        "new_chapters", "Новые главы",
                        NotificationManager.IMPORTANCE_DEFAULT);
                channel.setDescription("Новые главы манги из библиотеки");
                nm.createNotificationChannel(channel);
            }
            Intent launch = activity.getPackageManager()
                    .getLaunchIntentForPackage(activity.getPackageName());
            PendingIntent pending = launch == null ? null : PendingIntent.getActivity(
                    activity, 72, launch,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            Notification.Builder builder = Build.VERSION.SDK_INT >= 26
                    ? new Notification.Builder(activity, "new_chapters")
                    : new Notification.Builder(activity);
            builder.setSmallIcon(R.mipmap.ic_launcher)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setStyle(new Notification.BigTextStyle().bigText(text))
                    .setAutoCancel(true);
            if (pending != null) builder.setContentIntent(pending);
            int id = 1000 + Math.abs(idText.hashCode() % 100000);
            nm.notify(id, builder.build());
        } catch (RuntimeException e) {
            Log.e("Scroll", "notify failed", e);
        }
    }

    /** Обновить виджет «Продолжить чтение» на рабочем столе. */
    public static void updateWidget(final Activity activity, final String title,
                                    final String sub) {
        try {
            SharedPreferences prefs = activity.getSharedPreferences(
                    "scroll_widget", Context.MODE_PRIVATE);
            prefs.edit().putString("title", title).putString("sub", sub).apply();
            AppWidgetManager manager = AppWidgetManager.getInstance(activity);
            int[] ids = manager.getAppWidgetIds(
                    new ComponentName(activity, ContinueWidget.class));
            for (int id : ids) {
                ContinueWidget.updateOne(activity, manager, id);
            }
        } catch (RuntimeException e) {
            Log.e("Scroll", "widget update failed", e);
        }
    }

    private static void toast(final Activity activity, final String text) {
        activity.runOnUiThread(new Runnable() {
            @Override public void run() {
                Toast.makeText(activity, text, Toast.LENGTH_LONG).show();
            }
        });
    }
}
