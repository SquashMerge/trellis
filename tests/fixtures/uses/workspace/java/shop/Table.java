package shop;

import static shop.Rates.flat;

import java.util.function.IntUnaryOperator; import java.util.function.Supplier;
import java.util.stream.IntStream;

class Table {
    private final IntUnaryOperator byName = Rates::flat;

    int direct() {
        return flat(3);
    }

    int mapped(Rates rates) {
        return IntStream.of(1, 2).map(Rates::flat).map(rates::scaled).sum();
    }

    int cast() {
        return ((IntUnaryOperator) Rates::flat).applyAsInt(4);
    }

    int made() {
        Supplier<Rates> later = Rates::new;
        return new Rates().scaled(5);
    }
}
