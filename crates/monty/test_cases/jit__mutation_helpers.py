# A direct arithmetic helper can see earlier staged stores.
def ratio(x, divisor):
    return x / divisor


def move(rows, n):
    for _ in range(n):
        for pair, divisor in rows:
            pair[0] += 1.0
            pair[1] += ratio(pair[0], divisor)


point = [0.0, 0.0]
move([(point, 2.0)], 1100)
assert point == [1100.0, 302775.0]

# A callee bailout after a write must replay the earlier effects exactly once.
try:
    move([(point, 0.0)], 1100)
except ZeroDivisionError:
    pass
else:
    raise AssertionError('missing division error')
assert point == [1101.0, 302775.0]

# Rebinding to an effectful function must take the interpreter path.
original = ratio
seen = []


def replacement(x, divisor):
    seen.append(x)
    return divisor


ratio = replacement
move([(point, 2.0)], 1100)
assert point == [2201.0, 304975.0]
assert len(seen) == 1100
assert seen[0] == 1102.0
assert seen[-1] == 2201.0
ratio = original
move([(point, 1.0)], 1100)
assert point == [3301.0, 3331625.0]
