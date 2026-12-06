package demo;

public class Overloads {
    /** Takes an int. */
    public int f(int x) {
        return x;
    }

    public int f(String s) {
        return s.length();
    }

    public static int f(long x) {
        return (int) x;
    }

    public int g() {
        return f(1) + f("a");
    }
}
