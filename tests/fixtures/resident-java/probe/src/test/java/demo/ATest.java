package demo;

public class ATest {
    public boolean check() {
        return new A().value() == 1 && new UsesConsts().k() == 6;
    }
}
