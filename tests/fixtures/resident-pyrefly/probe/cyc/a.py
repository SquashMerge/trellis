from cyc import b


def fa(n):
    if n:
        return b.fb(n - 1)
    return {"k": 1}


x = fa(3)
x.keys()
