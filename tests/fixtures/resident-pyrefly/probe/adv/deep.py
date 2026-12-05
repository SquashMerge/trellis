from adv.use import Leaf


class Sub(Leaf):
    def ping(self) -> int:
        return 6

    def pong(self) -> int:
        return 7
