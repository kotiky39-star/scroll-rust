package com.maxim.tush.rust;

import android.app.Activity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.widget.Toast;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;

/** Пикер файла из приложения: ACTION_OPEN_DOCUMENT, копия выбранного файла
 *  в приватный каталог picked/ и маркер import-ready. Rust замечает маркер
 *  при возврате в приложение и импортирует обычным путём. */
public final class PickerActivity extends Activity {
    private static final int REQUEST = 41;
    private static final long MAX_BYTES = 512L * 1024 * 1024;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
                "application/zip", "application/x-zip-compressed",
                "application/vnd.comicbook+zip", "application/x-cbz",
                "application/pdf", "application/json",
                "image/jpeg", "image/png", "image/webp", "image/gif"
        });
        try {
            startActivityForResult(intent, REQUEST);
        } catch (RuntimeException e) {
            Toast.makeText(this, "Не удалось открыть выбор файла.", Toast.LENGTH_LONG).show();
            finish();
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQUEST || resultCode != RESULT_OK || data == null
                || data.getData() == null) {
            finish();
            return;
        }
        final Uri uri = data.getData();
        new Thread(new Runnable() {
            @Override public void run() { copy(uri); }
        }, "scroll-picker").start();
    }

    private void copy(Uri uri) {
        try {
            String name = displayName(uri);
            String safe = name.replaceAll("[^A-Za-z0-9._-]", "_");
            if (safe.isEmpty() || safe.equals(".") || safe.equals("..")) {
                safe = "import.bin";
            }
            if (safe.length() > 120) {
                safe = safe.substring(safe.length() - 120);
            }
            File dir = new File(getFilesDir(), "picked");
            if (!dir.isDirectory() && !dir.mkdirs()) {
                throw new java.io.IOException("mkdir");
            }
            File out = new File(dir, safe);
            long total = 0;
            try (InputStream in = getContentResolver().openInputStream(uri);
                 OutputStream os = new FileOutputStream(out)) {
                if (in == null) {
                    throw new java.io.IOException("open");
                }
                byte[] buf = new byte[65536];
                int n;
                while ((n = in.read(buf)) > 0) {
                    total += n;
                    if (total > MAX_BYTES) {
                        os.close();
                        out.delete();
                        throw new java.io.IOException("too big");
                    }
                    os.write(buf, 0, n);
                }
            }
            File marker = new File(dir, "import-ready");
            try (FileOutputStream os = new FileOutputStream(marker)) {
                os.write(safe.getBytes("UTF-8"));
            }
        } catch (Exception e) {
            runOnUiThread(new Runnable() {
                @Override public void run() {
                    Toast.makeText(PickerActivity.this,
                            "Не удалось прочитать выбранный файл.", Toast.LENGTH_LONG).show();
                }
            });
        } finally {
            finish();
        }
    }

    private String displayName(Uri uri) {
        Cursor cursor = null;
        try {
            cursor = getContentResolver().query(uri, null, null, null, null);
            if (cursor != null && cursor.moveToFirst()) {
                int i = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (i >= 0) {
                    String name = cursor.getString(i);
                    if (name != null && !name.isEmpty()) {
                        return name;
                    }
                }
            }
        } catch (RuntimeException ignored) {
        } finally {
            if (cursor != null) {
                cursor.close();
            }
        }
        return "import.bin";
    }
}
