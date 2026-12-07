package demo;

public class UsesOverloads {
    public int all(Overloads o) {
        return o.f(1) + o.f("x") + Overloads.f(2L) + o.g();
    }
}
