package demo;

public record Rec(int x, String y) {
    public Rec {
        if (x < 0) throw new IllegalArgumentException();
    }

    public int twice() {
        return x * 2;
    }
}
