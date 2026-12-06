package demo;

public class UsesLombok {
    public int use() {
        LombokBean b = LombokBean.builder().count(2).label("x").build();
        b.setCount(3);
        return b.getCount() + b.getLabel().length();
    }
}
