"""Measure checkout through first result on a warm worker. Run with python scripts/bench_prelude.py."""

from statistics import median, quantiles
from time import perf_counter_ns

from pydantic_monty import Monty

MODULES = (
    'asyncio, base64, bisect, collections, copy, csv, dataclasses, datetime, decimal, functools, '
    'hashlib, heapq, io, itertools, json, math, os, random, re, statistics, textwrap, time, typing'
)
CASES = {
    'disabled': (False, '42'),
    'unused': (True, '42'),
    'json': (True, "json.loads('42')"),
    'explicit json': (False, "import json\njson.loads('42')"),
    'textwrap': (True, "int(textwrap.dedent('  42'))"),
    'all 23 lazy': (True, f'_ = ({MODULES})\n42'),
    'all 23 explicit': (False, f'import {MODULES}\n42'),
}


def benchmark(rounds: int, *, type_check: bool) -> None:
    print(f'{rounds} sessions per case, {type_check=}')
    timings: dict[str, list[float]] = {name: [] for name in CASES}
    with Monty(max_processes=1, max_checkouts_per_worker=None) as pool:
        for i in range(-10, rounds):
            # Alternate the order to balance any drift in worker latency.
            for name in CASES if i % 2 else reversed(CASES):
                prelude, code = CASES[name]
                start = perf_counter_ns()
                with pool.checkout(prelude=prelude, type_check=type_check) as session:
                    result = session.feed_run(code)
                    elapsed = (perf_counter_ns() - start) / 1000
                assert result == 42
                if i >= 0:
                    timings[name].append(elapsed)

    for name, times in timings.items():
        p95 = quantiles(times, n=20)[-1]
        print(f'{name:16} median {median(times):8.1f} µs   p95 {p95:8.1f} µs')


if __name__ == '__main__':
    benchmark(1000, type_check=False)
    benchmark(100, type_check=True)
