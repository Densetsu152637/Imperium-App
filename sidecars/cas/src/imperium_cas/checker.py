"""Checks a value against the schemas in `schemas.py`, instead of `jsonschema` (front side).

It covers exactly the keywords those schemas use, with the JSON Schema meaning: a keyword about
one type of value says nothing about another, and a number with no fraction is an `integer`. A
message names where the value is wrong, never the value itself, and a key only if it is short
and plain, so nothing hostile is echoed.
"""

import re

KEYWORDS = frozenset(
    {
        "type",
        "enum",
        "maxLength",
        "pattern",
        "minimum",
        "maximum",
        "minItems",
        "maxItems",
        "items",
        "properties",
        "required",
        "additionalProperties",
        "propertyNames",
    }
)
PLAIN_KEY = r"[A-Za-z0-9_]{1,32}"


def shown(key: str) -> str:
    return f"'{key}'" if re.fullmatch(PLAIN_KEY, key) else "a key"


def number(value) -> bool:
    return isinstance(value, int | float) and not isinstance(value, bool)


def of_type(value, name: str) -> bool:
    if name == "object":
        return isinstance(value, dict)
    if name == "array":
        return isinstance(value, list)
    if name == "string":
        return isinstance(value, str)
    if name == "boolean":
        return isinstance(value, bool)
    return number(value) and (isinstance(value, int) or value.is_integer())


def problem(schema: dict, value, where: str = "the arguments") -> str | None:
    """The first way `value` breaks `schema`, as `<where>: <what>`, or `None`."""
    kind = schema.get("type")
    if kind is not None and not of_type(value, kind):
        return f"{where}: must be of type {kind}"
    allowed = schema.get("enum")
    if allowed is not None and value not in allowed:
        return f"{where}: must be one of {', '.join(allowed)}"
    if isinstance(value, str):
        return string_problem(schema, value, where)
    if number(value):
        return number_problem(schema, value, where)
    if isinstance(value, list):
        return array_problem(schema, value, where)
    if isinstance(value, dict):
        return object_problem(schema, value, where)
    return None


def string_problem(schema: dict, value: str, where: str) -> str | None:
    if len(value) > schema.get("maxLength", len(value)):
        return f"{where}: is longer than {schema['maxLength']} characters"
    if "pattern" in schema and re.search(schema["pattern"], value) is None:
        return f"{where}: is not a valid name (letters, digits and single _)"
    return None


def number_problem(schema: dict, value, where: str) -> str | None:
    if "minimum" in schema and value < schema["minimum"]:
        return f"{where}: is less than {schema['minimum']}"
    if "maximum" in schema and value > schema["maximum"]:
        return f"{where}: is more than {schema['maximum']}"
    return None


def array_problem(schema: dict, value: list, where: str) -> str | None:
    if len(value) < schema.get("minItems", 0):
        return f"{where}: needs at least {schema['minItems']} items"
    if len(value) > schema.get("maxItems", len(value)):
        return f"{where}: takes at most {schema['maxItems']} items"
    if "items" in schema:
        for index, item in enumerate(value):
            found = problem(schema["items"], item, f"{where}/{index}")
            if found is not None:
                return found
    return None


def object_problem(schema: dict, value: dict, where: str) -> str | None:
    for key in schema.get("required", []):
        if key not in value:
            return f"{where}: '{key}' is required"
    properties = schema.get("properties", {})
    others = schema.get("additionalProperties", True)
    for key, item in value.items():
        if "propertyNames" in schema:
            found = problem(schema["propertyNames"], key, f"{where}: a key")
            if found is not None:
                return found
        inner = properties.get(key)
        if inner is None:
            if others is False:
                return f"{where}: {shown(key)} is not allowed"
            inner = {} if others is True else others
        found = problem(inner, item, f"{where}/{key}" if re.fullmatch(PLAIN_KEY, key) else where)
        if found is not None:
            return found
    return None
