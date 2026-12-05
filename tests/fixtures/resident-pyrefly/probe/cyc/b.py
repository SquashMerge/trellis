from cyc import a


def fb(n):
    if n:
        return a.fa(n - 1)
    return [1]


y = fb(2)
y.count(1)
