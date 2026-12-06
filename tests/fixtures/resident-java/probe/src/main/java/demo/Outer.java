package demo;

import java.util.List;
import java.util.function.Function;

public class Outer {
    public static class Nested {
        public int n() {
            return 1;
        }
    }

    public class Inner {
        public int i() {
            return value + 1;
        }
    }

    private int value = 2;

    public List<Integer> map(List<Integer> in) {
        Function<Integer, Integer> f = x -> x + value;
        Runnable r = new Runnable() {
            @Override
            public void run() {
                value++;
            }
        };
        r.run();
        return in.stream().map(f).toList();
    }
}
