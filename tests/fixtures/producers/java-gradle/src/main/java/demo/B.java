package demo;

import demo.lib.Helper;

public class B {
    public int twice(A a) {
        return a.value() * Helper.two();
    }
}
