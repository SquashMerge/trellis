from adv.base import Mid, Point, Root, documented, kwfunc
from adv.hub import ROOT_CONST
from adv.inter import INST, MID

alias_fn = documented
alias_cls = Root


class Leaf(Mid):
    size: int = 3

    def ping(self) -> int:
        return 5


def run() -> int:
    m = Mid()
    m.ping()
    INST.pong()
    point = Point(x=1, y=2)
    return m.size + MID.size + point.y + ROOT_CONST + kwfunc(value=1)
