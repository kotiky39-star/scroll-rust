package com.maxim.tush.rust;

import android.app.NativeActivity;
import android.view.KeyEvent;

/** Android-only input bridge. Actual page/scroll logic is shared Rust code. */
public final class ScrollActivity extends NativeActivity {
    private final ReaderKeys keys = new ReaderKeys();

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        final int code = event.getKeyCode();
        if (code == KeyEvent.KEYCODE_VOLUME_UP || code == KeyEvent.KEYCODE_VOLUME_DOWN) {
            final int turn = code == KeyEvent.KEYCODE_VOLUME_DOWN ? 1 : -1;
            switch (event.getAction()) {
                case KeyEvent.ACTION_DOWN:
                    if (keys.down(turn, event.getRepeatCount() != 0)) return true;
                    break;
                case KeyEvent.ACTION_UP:
                    if (keys.up(turn)) return true;
                    break;
                default: break;
            }
        }
        return super.dispatchKeyEvent(event);
    }

    /** Called through JNI by the reader. Off the reader the OS handles normal volume. */
    public int takeReaderTurn(boolean enabled) { return keys.poll(enabled); }

    @Override protected void onPause() { keys.poll(false); super.onPause(); }
}
