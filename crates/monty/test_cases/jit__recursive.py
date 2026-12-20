# The hot method returns a pair. The second argument is invariant throughout the recursion.
class Offset:
    def __init__(self, shift):
        self.shift = shift


class Node:
    def __init__(self, child, x):
        self.child = child
        self.x = x

    def fold(self, offset, scale):
        if self.child:
            left, right = self.child.fold(offset, scale)
            return left + self.x * scale, right + offset.shift
        return 0, 0


offset = Offset(0.5)
leaf = Node(None, 0.0)
branch = Node(leaf, 2.0)
root = Node(branch, 1.0)
for _ in range(1200):
    assert root.fold(offset, 2.0) == (6.0, 1.0)
assert type(leaf.fold(offset, 2.0)[0]) is int
offset.shift = 1.5
assert root.fold(offset, 2.0) == (6.0, 3.0)

# An instance override must be seen even when its class still has the original method.
branch.fold = lambda offset, scale: (10, 20)
assert root.fold(offset, 2.0) == (12.0, 21.5)
del branch.fold
branch.x = 4
assert root.fold(offset, 2.0) == (10.0, 3.0)
branch.x = 2.0
assert root.fold(offset, 2.0) == (6.0, 3.0)

# A recursive cycle must eventually raise in the interpreter.
leaf.child = root
try:
    root.fold(offset, 2.0)
except RecursionError:
    pass
else:
    raise AssertionError('missing recursion limit')
