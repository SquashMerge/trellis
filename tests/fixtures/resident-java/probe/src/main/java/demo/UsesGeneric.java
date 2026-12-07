package demo;

public class UsesGeneric {
    public String top() {
        Generic<String> g = new Generic<>();
        g.add("a");
        g.add("b");
        return g.max();
    }
}
