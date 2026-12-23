package com.maxim.tush.rust;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.util.Log;
import android.widget.Toast;

/** Результат установки обновления: подтверждение пользователя, успех, ошибка. */
public final class InstallReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (intent == null || !intent.hasExtra(PackageInstaller.EXTRA_STATUS)) {
            Toast.makeText(context, "Android не сообщил результат обновления.", Toast.LENGTH_LONG).show();
            return;
        }
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, Integer.MIN_VALUE);
        Log.i("Scroll", "install status=" + status);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirm != null) {
                confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                context.startActivity(confirm);
            } else {
                int sessionId = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1);
                if (sessionId >= 0) {
                    try {
                        context.getPackageManager().getPackageInstaller().abandonSession(sessionId);
                    } catch (RuntimeException ignored) {}
                }
                Toast.makeText(context, "Не удалось открыть подтверждение Android. Вернись в Scroll и попробуй снова.", Toast.LENGTH_LONG).show();
            }
            return;
        }
        String message;
        switch (status) {
            case PackageInstaller.STATUS_SUCCESS:
                message = "Обновление установлено."; break;
            case PackageInstaller.STATUS_FAILURE_ABORTED:
                message = "Установка отменена. Текущая версия не изменена."; break;
            case PackageInstaller.STATUS_FAILURE_STORAGE:
                message = "Не хватает места для обновления. Текущая версия не изменена."; break;
            case PackageInstaller.STATUS_FAILURE_BLOCKED:
                message = "Android заблокировал установку обновления."; break;
            case PackageInstaller.STATUS_FAILURE_INVALID:
            case PackageInstaller.STATUS_FAILURE_CONFLICT:
            case PackageInstaller.STATUS_FAILURE_INCOMPATIBLE:
                message = "Обновление несовместимо или повреждено. Текущая версия не изменена."; break;
            default:
                message = "Android не подтвердил установку обновления (код " + status + ").";
        }
        Toast.makeText(context, message, Toast.LENGTH_LONG).show();
    }
}
