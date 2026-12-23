package com.maxim.tush.rust;

import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.widget.RemoteViews;

/** Виджет «Продолжить чтение»: последний тайтл и глава из SharedPreferences,
 *  которые обновляет Rust через Updater.updateWidget. Тап открывает Scroll. */
public final class ContinueWidget extends AppWidgetProvider {
    @Override
    public void onUpdate(Context context, AppWidgetManager manager, int[] ids) {
        for (int id : ids) {
            updateOne(context, manager, id);
        }
    }

    static void updateOne(Context context, AppWidgetManager manager, int id) {
        SharedPreferences prefs = context.getSharedPreferences(
                "scroll_widget", Context.MODE_PRIVATE);
        String title = prefs.getString("title", "Scroll");
        String sub = prefs.getString("sub", "Продолжить чтение");
        RemoteViews views = new RemoteViews(context.getPackageName(),
                R.layout.widget_continue);
        views.setTextViewText(R.id.widget_title, title);
        views.setTextViewText(R.id.widget_sub, sub);
        Intent launch = context.getPackageManager()
                .getLaunchIntentForPackage(context.getPackageName());
        if (launch != null) {
            PendingIntent pending = PendingIntent.getActivity(context, 73, launch,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            views.setOnClickPendingIntent(R.id.widget_root, pending);
        }
        manager.updateAppWidget(id, views);
    }
}
