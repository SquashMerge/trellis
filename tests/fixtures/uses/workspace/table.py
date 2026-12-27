import functools

import rates
from rates import flat
from rates import flat as plain

TABLE = {"flat": flat, "plain": plain}


def direct():
    return flat(3)


def mapped(xs):
    return list(map(rates.flat, xs))


def chosen():
    return flat


def grouped():
    return (flat)(4)


def either(other):
    return (flat or other)(5)


@functools.wraps(flat)
def wrapped(x):
    return x


@flat
def decorated():
    pass


__all__ = ["flat"]

rates.flat = plain


def renamed():
    return plain(6)
