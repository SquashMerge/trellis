from typing import Callable, Protocol, overload


class Left:
    def method(self) -> int:
        return 1


class Right:
    def method(self) -> int:
        return 2


class Runner(Protocol):
    def method(self) -> int: ...


@overload
def overloaded(value: int) -> int: ...
@overload
def overloaded(value: str) -> str: ...
def overloaded(value: int | str) -> int | str:
    return value


def first() -> int:
    return 1


def second() -> int:
    return 2


def union_site(value: Left | Right) -> int:
    return value.method()  # site: union


def overload_site() -> int:
    return overloaded(1)  # site: overload


def protocol_site(value: Runner) -> int:
    return value.method()  # site: protocol


def reassigned_site() -> int:
    target = first
    target = second
    return target()  # site: reassigned


def dynamic_site(flag: bool) -> int:
    target: Callable[[], int] = first if flag else second
    return target()  # site: dynamic


def edited_site(flag: bool) -> int:
    target = first  # edit: make ambiguous
    return target()  # site: edited


def later() -> int:
    return 3


def direct_site() -> int:
    return first()  # site: direct


def inferred_site(flag: bool) -> int:
    value = Left() if flag else Right()
    return value.method()  # site: inferred


def narrowed_site(value: Left | Right) -> int:
    if isinstance(value, Right):
        return value.method()  # site: narrowed
    return 0


def rebound_site() -> int:
    return later()  # site: rebound


later = first  # rebinds the module name `later` after its def
