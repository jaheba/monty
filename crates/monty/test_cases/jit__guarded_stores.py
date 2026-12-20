# Aliases must see earlier writes. A later exception must never repeat them.
class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y


class Shift:
    def __init__(self, point):
        self.first = point
        self.second = point

    def move(self, divisor):
        self.first.x += 1.0
        self.second.y += self.first.x / divisor


point = Point(0.0, 0.0)
shift = Shift(point)
for _ in range(1100):
    shift.move(1.0)
assert (point.x, point.y) == (1100.0, 605550.0)
try:
    shift.move(0.0)
except ZeroDivisionError:
    pass
else:
    raise AssertionError('missing division error')
assert (point.x, point.y) == (1101.0, 605550.0)
shift.second = Point(4.0, 0.0)
shift.move(2.0)
assert (point.x, shift.second.y) == (1102.0, 551.0)
shift.second.y = 'changed'
try:
    shift.move(1.0)
except TypeError:
    pass
else:
    raise AssertionError('missing field type error')
assert point.x == 1103.0


def step(rows, count):
    for _ in range(count):
        for left, right, [x, y] in rows:
            left[0] += 1.0
            right[1] += x + right[0]


pair = [0.0, 0.0]
step([(pair, pair, pair)], 1100)
assert pair == [1100.0, 1210000.0]
other = [5.0, 0.0]
step([(pair, other, pair)], 1100)
assert pair == [2200.0, 1210000.0]
assert other == [5.0, 1819950.0]


def scale(rows, count):
    for _ in range(count):
        for vec, denominator in rows:
            vec[0] += 1.0
            vec[1] += vec[0] / denominator[0]


values = [0.0, 0.0]
scale([(values, [1.0])], 1100)
assert values == [1100.0, 605550.0]
try:
    scale([(values, [0.0])], 1100)
except ZeroDivisionError:
    pass
else:
    raise AssertionError('missing list division error')
assert values == [1101.0, 605550.0]

# Changing the global range binding must invalidate the loop.
range = lambda n: [1]
scale([(values, [1.0])], 1100)
assert values == [1102.0, 606652.0]
