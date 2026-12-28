# Language guide: Python

Role: shared. Lane: core. Load when: writing or reviewing Python code.

## Paradigm

- Procedural or functional core with classes for domain state and behaviour, per the [language defaults](../conventions.md#language-defaults).
- Apply the [functional rules for Python](../patterns/functional.md#python): frozen dataclasses, comprehensions over accumulator loops, no argument mutation, `match` over union types, parse at the boundary.

## Conventions

- PEP 8 naming: `snake_case` functions and variables, `PascalCase` classes, `UPPER_CASE` constants, `_private` for internal names. PEP 257 docstrings for public APIs.
- Format with `ruff format` (Black-compatible) or Black; lint with Ruff. A good starting rule set: `E`, `F`, `W`, `I` (isort), `B` (bugbear), `UP` (pyupgrade), `SIM`, `C4`, `PERF`, `RUF`, plus `S` (bandit rules) for services.
- Every function signature must be annotated, including private helpers, async functions and methods. Give parameters and return values concrete types (including `-> None` where appropriate), with the ordinary implicit `self` and `cls` receiver convention. Use modern syntax (`list[int]`, `X | None`). Check with mypy `--strict` or pyright in strict mode; avoid `Any` and unexplained `# type: ignore`. Use `Protocol` for structural interfaces and `TypedDict` or dataclasses instead of loose dicts.
- Errors: raise specific exception classes, catch the narrowest type, chain with `raise ... from err`; never use a bare `except:`. Use context managers (`with`) for every resource.
- Layout: `src/` package layout with `pyproject.toml`; one lock file managed by uv, Poetry or pip-tools; absolute imports.

Both signatures should remain annotated when the parser changes:

```python
def _decode_count(raw: str) -> int:
    return int(raw)


def decode_total(raw: str) -> int:
    return _decode_count(raw)
```

## Safety

- Mutable default arguments (`def f(x=[])`) are shared across calls; use `None` and create inside.
- Never call `eval`, `exec`, `pickle.load` or `yaml.load` (without `SafeLoader`) on untrusted data; use `yaml.safe_load` and JSON.
- Build SQL with driver parameters, not f-strings; run subprocesses with argument lists, not `shell=True`.
- Late-binding closures in loops capture the variable, not its value.
- `asyncio`: keep references to created tasks, await or cancel them, and never call blocking I/O inside a coroutine.
- Floating point: use `decimal.Decimal` for money and `math.isclose` for comparisons.

## Performance

- Prefer NumPy or pandas vectorised operations over Python loops on numeric data, because the loop runs in C.
- Prefer comprehensions, `map` with built-ins, `sum`, `any` and `all` over manual loops, because they avoid per-iteration bytecode overhead.
- Prefer `set` or `dict` membership over `list` membership for repeated lookups (O(1) vs O(n)).
- Prefer generators and `itertools` over building intermediate lists when data is consumed once, because memory stays constant.
- Prefer `"".join(parts)` over `+=` string building in loops.
- Prefer binding hot attributes and globals to locals in tight loops (`append = out.append`) only on measured hot paths, because attribute and global lookups cost a dictionary access each time.
- Prefer `__slots__` (or `@dataclass(slots=True)`) for classes with many instances, because it removes the per-instance `__dict__` and cuts memory.
- Prefer `functools.lru_cache` or `functools.cache` for pure, repeated, expensive calls with hashable arguments.
- Prefer `collections.deque` over `list.pop(0)`, `heapq` over repeated sorting, and `bisect` over linear search in sorted lists.
- Prefer compiling regexes once at module level (`re.compile`) when used in loops.
- Prefer `str.translate`, `str.startswith` with tuples and slicing over regexes for simple text work.

## Workloads

- Data processing: pandas or Polars with vectorised expressions; Polars lazy frames or DuckDB for larger-than-memory or columnar data; read Parquet with only needed columns; avoid `DataFrame.apply` and `iterrows` on large frames.
- Numeric: NumPy broadcasting and in-place operations (`out=`); Numba `@njit` for loops that do not vectorise.
- Streaming files: iterate the file object line by line or in chunks; `csv` and `json` streaming readers; never `read()` an unbounded file.
- I/O-bound concurrency: `asyncio` with an async client (httpx, aiohttp, asyncpg), bounded by a semaphore; threads (`concurrent.futures.ThreadPoolExecutor`) for blocking libraries.
- CPU-bound parallelism: `multiprocessing` or `ProcessPoolExecutor` with large chunks to amortise pickling; free-threaded CPython builds only after checking that dependencies support them.
- Escape hatches: mypyc for typed pure-Python modules, Cython, or a Rust extension (PyO3); PyPy for long-running pure-Python code.
- Startup-sensitive CLIs: import heavy modules lazily inside the functions that need them.

## Tooling

- `ruff format --check .` and `ruff check .`
- `mypy --strict <package>` or `pyright`
- `pytest` (with `pytest-cov` for coverage)
- `pip-audit` for dependency vulnerabilities; Bandit or Ruff `S` rules for security lints
- Profiling: `cProfile`, py-spy, Scalene; `timeit` or pytest-benchmark for micro-benchmarks
