package demo;

public class UsesRec {
    public int use() {
        Rec r = new Rec(1, "a");
        return r.x() + r.twice() + Color.RED.code() + r.y().length();
    }
}
