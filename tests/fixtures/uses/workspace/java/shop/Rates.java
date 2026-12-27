package shop;

class Rates {
    static int flat(int amount) {
        return amount / 10;
    }

    int scaled(int amount) {
        return amount * 2;
    }

    Rates() {
    }
}
