package com.maxim.tush.rust;

/** Small bridge queue: Android UI thread produces, Slint event thread consumes. */
final class ReaderKeys {
    private final int[] pending = new int[16];
    private int head, size, held;
    private boolean enabled;
    synchronized int poll(boolean on) {
        enabled = on;
        if (!on) { head = 0; size = 0; return 0; }
        if (size == 0) return 0;
        int direction = pending[head];
        head = (head + 1) % pending.length;
        size--;
        return direction;
    }
    synchronized boolean down(int direction, boolean repeat) {
        int bit = direction == 1 ? 1 : 2;
        if (repeat) return (held & bit) != 0;
        if (!enabled) { held &= ~bit; return false; }
        held |= bit;
        if (size < pending.length) {
            pending[(head + size) % pending.length] = direction;
            size++;
        }
        return true;
    }
    synchronized boolean up(int direction) {
        int bit = direction == 1 ? 1 : 2;
        boolean consumed = (held & bit) != 0;
        held &= ~bit;
        return consumed;
    }
}
