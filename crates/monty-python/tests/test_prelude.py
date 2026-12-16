import pytest
from inline_snapshot import snapshot

from pydantic_monty import AsyncMonty, Monty, MontyRuntimeError, MontyTypingError


def test_prelude_names(pool: Monty):
    with pool.checkout() as session:
        assert session.feed_run("getattr(json, 'loads')('42')") == snapshot(42)
        assert session.feed_run('def f(): return math.sqrt(9)\nf()') == snapshot(3.0)
        assert session.feed_run("eval('math.sqrt(16)', {})") == snapshot(4.0)
        assert session.feed_run('m = json\nimport json as explicit\nm is explicit') is True
        with pytest.raises(MontyRuntimeError, match='AttributeError'):
            session.feed_run('json.missing')
        with pytest.raises(MontyRuntimeError, match='NameError'):
            session.feed_run('del json')
        with pytest.raises(MontyRuntimeError, match='NameError'):
            session.feed_run('pathlib')


def test_prelude_scopes(pool: Monty):
    with pool.checkout() as session:
        session.feed_run(
            """
def outer(offset):
    def inner():
        return statistics.mean([offset, offset + 2])
    return inner

class Config:
    pattern = re.compile('a+')

assert outer(5)() == 6
assert Config.pattern.fullmatch('aaa')
assert (lambda: json.loads('42'))() == 42
assert [textwrap.dedent(line) for line in ['  a', ' b']] == ['a', 'b']
"""
        )


def test_prelude_exec_globals(pool: Monty):
    with pool.checkout() as session:
        session.feed_run(
            """
ns = {}
exec('def read(): return json', ns)
assert ns['read']() is json
assert 'json' not in ns
ns['json'] = 42
assert ns['read']() == 42
del ns['json']
assert ns['read']() is json
"""
        )


def test_prelude_exception_handler(pool: Monty):
    with pool.checkout() as session:
        session.feed_run(
            """
try:
    json.loads('[')
except json.JSONDecodeError as exc:
    assert isinstance(exc, ValueError)
else:
    raise AssertionError('expected invalid JSON')
"""
        )


def test_prelude_vendored(pool: Monty):
    with pool.checkout() as session:
        assert session.feed_run("textwrap.dedent('  hello')") == snapshot('hello')
        assert session.feed_run('heapq.nsmallest(2, [3, 1, 2])') == snapshot([1, 2])
        assert session.feed_run("io.StringIO('test').read()") == snapshot('test')


def test_prelude_shadowing(pool: Monty):
    with pool.checkout() as session:
        host = {'json': 'host'}
        assert session.feed_run("json.loads('42')", external_lookup=host) == snapshot(42)
        assert session.feed_run('json', inputs=host) == snapshot('host')
        assert session.feed_run('json = 3\njson') == snapshot(3)
        assert session.feed_run("del json\njson.loads('42')") == snapshot(42)
        with pytest.raises(MontyRuntimeError, match='TypeError'):
            session.feed_run('math()', external_lookup={'math': lambda: 1})
        with pytest.raises(MontyRuntimeError, match='UnboundLocalError'):
            session.feed_run('def f():\n    x = json\n    json = 1\nf()')


def test_checked_prelude_shadowing(pool: Monty):
    with pool.checkout(type_check=True) as session:
        assert session.feed_run("json = 3\ndel json\njson.loads('42')") == snapshot(42)


def test_no_prelude(pool: Monty):
    with pool.checkout(prelude=False) as session:
        with pytest.raises(MontyRuntimeError, match='NameError'):
            session.feed_run("json.loads('42')")
        assert session.feed_run('json', external_lookup={'json': 'host'}) == snapshot('host')
        assert session.feed_run("import json\njson.loads('42')") == snapshot(42)


@pytest.mark.parametrize('prelude', [True, False])
def test_prelude_type_check_and_restore(pool: Monty, prelude: bool):
    with pool.checkout(type_check=True, prelude=prelude) as session:
        session.feed_run('x = 9')
        state = session.dump()
    with pool.checkout(prelude=not prelude) as session:
        session.load_session(state)
        if prelude:
            assert session.feed_run('math.sqrt(x)') == snapshot(3.0)
            with pytest.raises(MontyTypingError, match='missing'):
                session.feed_run('json.missing')
        else:
            with pytest.raises(MontyTypingError, match='math'):
                session.feed_run('math.sqrt(x)')


async def test_async_prelude():
    async with AsyncMonty() as pool:
        async with pool.checkout() as session:
            assert await session.feed_run("json.loads('42')") == snapshot(42)
        async with pool.checkout(prelude=False) as session:
            with pytest.raises(MontyRuntimeError, match='NameError'):
                await session.feed_run('json')
