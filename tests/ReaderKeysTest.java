package com.maxim.tush.rust;
public final class ReaderKeysTest {
    private static void check(boolean b) { if (!b) throw new AssertionError(); }
    public static void main(String[] args) {
        ReaderKeys k = new ReaderKeys();
        check(!k.down(1, false) && !k.up(1));
        check(k.poll(true) == 0);
        check(k.down(1, false) && k.down(1, true) && k.up(1));
        check(k.down(-1, false) && k.up(-1));
        check(k.poll(true) == 1 && k.poll(true) == -1 && k.poll(true) == 0);
        check(k.down(1, false)); check(k.poll(false) == 0);
        check(k.up(1) && !k.down(1, false));
        check(k.poll(true) == 0);
        for (int i=0; i<30; ++i) { check(k.down(1,false)); check(k.up(1)); }
        for (int i=0; i<16; ++i) check(k.poll(true)==1);
        check(k.poll(true)==0);
        System.out.println("PASS: focus, directions, repeat, release and capacity");
    }
}
