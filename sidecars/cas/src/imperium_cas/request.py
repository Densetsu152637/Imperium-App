"""Reads one `cas-request/1` request (front side, no SymPy).

Anything wrong with the request refuses the whole of it, so nothing is calculated and no worker
starts: bytes over 1 MiB, anything but one JSON object in UTF-8 without repeated keys, an unknown
key, a bad or repeated `id`, more than 32 calculations, a function outside the eleven, or
arguments that break the function's schema. A message never repeats the request's text.
"""

import json
import re

from .checker import problem
from .schemas import FUNCTION_SCHEMAS

SCHEMA = "cas-request/1"
MAX_BYTES = 1024 * 1024
MAX_CALCULATIONS = 32
ERROR_CHARS = 300  # a message is cut to this
ID = r"[A-Za-z0-9_-]{1,32}"


class RequestError(Exception):
    """Why the request is refused, as `parse: ...` (made by `refused`)."""


def refused(message: str) -> RequestError:
    return RequestError(f"parse: {message}"[:ERROR_CHARS])


def unique(pairs: list) -> dict:
    found = dict(pairs)
    if len(found) != len(pairs):
        raise refused("the request repeats a key")
    return found


def no_constant(name: str):
    raise refused("the request has a number that JSON does not allow")


def load(data: bytes):
    if len(data) > MAX_BYTES:
        raise refused("the request is over 1 MiB")
    try:
        text = data.decode("utf-8-sig")
    except UnicodeDecodeError as exc:
        raise refused(f"the request is not UTF-8 (byte {exc.start})") from None
    try:
        return json.loads(text, object_pairs_hook=unique, parse_constant=no_constant)
    except json.JSONDecodeError as exc:
        where = f"line {exc.lineno} column {exc.colno}"
        raise refused(f"the request is not valid JSON ({where})") from None
    except (ValueError, RecursionError):
        raise refused("the request has a number or a nesting that is too large") from None


def parse_request(data: bytes) -> list[dict]:
    """The calculations `[{"id", "function", "args"}]`, or raise `RequestError`."""
    request = load(data)
    if not isinstance(request, dict) or set(request) != {"schema", "calculations"}:
        raise refused("the request is an object with exactly 'schema' and 'calculations'")
    if request["schema"] != SCHEMA:
        raise refused(f"'schema' must be '{SCHEMA}'")
    calculations = request["calculations"]
    if not isinstance(calculations, list) or not 1 <= len(calculations) <= MAX_CALCULATIONS:
        raise refused(f"'calculations' is a list of 1 to {MAX_CALCULATIONS}")
    seen: set[str] = set()
    for index, item in enumerate(calculations):
        check_calculation(index, item, seen)
    return calculations


def check_calculation(index: int, item, seen: set[str]) -> None:
    where = f"calculation {index + 1}"
    if not isinstance(item, dict) or set(item) != {"id", "function", "args"}:
        raise refused(f"{where}: exactly 'id', 'function' and 'args' are needed")
    name = item["id"]
    if not isinstance(name, str) or re.fullmatch(ID, name) is None:
        raise refused(f"{where}: 'id' is 1 to 32 of letters, digits, _ and -")
    if name in seen:
        raise refused(f"{where}: 'id' is used twice")
    seen.add(name)
    function = item["function"]
    if not isinstance(function, str) or function not in FUNCTION_SCHEMAS:
        raise refused(f"{where}: the functions are {', '.join(FUNCTION_SCHEMAS)}")
    found = problem(FUNCTION_SCHEMAS[function]["input_schema"], item["args"])
    if found is not None:
        raise refused(f"{where}: {found}")
