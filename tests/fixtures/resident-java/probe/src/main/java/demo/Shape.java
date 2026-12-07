package demo;

/** A shape. */
public interface Shape {
    double area();

    default String name() {
        return "shape";
    }
}
