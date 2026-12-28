"""The eleven functions and their input schemas, as plain data (front side, no SymPy).

Ported from the MCP front's tool table (Imperium-App, `server.py`). The schemas use only the
JSON Schema keywords that `checker.py` implements.
"""

# The identifier pattern `[A-Za-z][A-Za-z0-9]*(_[A-Za-z0-9]+)*`, written shorter (the same
# language: a letter, then letters or digits, each optionally after one underscore). It ends in
# `(?![\s\S])`, a true end of string in both Python and ECMA-262 regular expressions: `$` also
# matches before a final newline in Python (so `x` and a newline would pass), and `\Z` is not
# an anchor in ECMA-262, the dialect JSON Schema specifies.
NAME_PATTERN = r"^[A-Za-z](_?[A-Za-z0-9])*(?![\s\S])"
ASSUMPTIONS = [
    "real",
    "positive",
    "negative",
    "nonnegative",
    "nonpositive",
    "nonzero",
    "integer",
    "rational",
    "finite",
]
SYNTAX = "Syntax: x^2, 2x, sqrt(x), pi, E, I, oo."

EXPRESSION = {"type": "string", "maxLength": 16384}
NAME = {"type": "string", "pattern": NAME_PATTERN}
ASSUME = {
    "type": "object",
    "propertyNames": {"pattern": NAME_PATTERN},
    "additionalProperties": {"type": "array", "items": {"enum": ASSUMPTIONS}},
}


def function(description: str, properties: dict, required: list[str]) -> dict:
    schema = {
        "type": "object",
        "properties": {**properties, "assume": ASSUME},
        "required": required,
        "additionalProperties": False,
    }
    return {"description": f"{description} {SYNTAX}", "input_schema": schema}


def integer(low: int, high: int) -> dict:
    return {"type": "integer", "minimum": low, "maximum": high}


EXPR = {"expression": EXPRESSION}
VAR = {"variable": NAME}
FUNCTION_SCHEMAS = {
    "simplify": function("Simplify an expression exactly.", EXPR, ["expression"]),
    "expand": function("Expand products and powers.", EXPR, ["expression"]),
    "factor": function(
        "Factor a polynomial, or an integer into primes.",
        {**EXPR, "gaussian": {"type": "boolean"}},
        ["expression"],
    ),
    "solve": function(
        "Solve equations (a = b, or an expression = 0) or one inequality; states the domain.",
        {
            "equations": {"type": "array", "items": EXPRESSION, "minItems": 1, "maxItems": 10},
            "variables": {"type": "array", "items": NAME, "minItems": 1, "maxItems": 10},
            "domain": {"enum": ["complex", "real"]},
        },
        ["equations"],
    ),
    "differentiate": function(
        "Differentiate.", {**EXPR, **VAR, "order": integer(1, 20)}, ["expression"]
    ),
    "integrate": function(
        "Antiderivative (no + C), or the definite integral with lower and upper.",
        {**EXPR, **VAR, "lower": EXPRESSION, "upper": EXPRESSION},
        ["expression"],
    ),
    "limit": function(
        "Limit as variable goes to `to` (oo allowed).",
        {**EXPR, **VAR, "to": EXPRESSION, "direction": {"enum": ["+", "-", "both"]}},
        ["expression", "to"],
    ),
    "series": function(
        "Taylor or Laurent series with its O() term.",
        {**EXPR, **VAR, "at": EXPRESSION, "order": integer(1, 50)},
        ["expression"],
    ),
    "matrix": function(
        "A matrix operation.",
        {
            "matrix": EXPRESSION,
            "operation": {
                "enum": [
                    "value",
                    "det",
                    "inverse",
                    "transpose",
                    "rank",
                    "rref",
                    "nullspace",
                    "eigenvalues",
                    "eigenvectors",
                    "charpoly",
                    "solve",
                ]
            },
            "rhs": EXPRESSION,
        },
        ["matrix", "operation"],
    ),
    "evaluate": function(
        "Decimal value to `digits` significant digits, with `at` values substituted.",
        {
            **EXPR,
            "digits": integer(1, 1000),
            "at": {
                "type": "object",
                "propertyNames": {"pattern": NAME_PATTERN},
                "additionalProperties": EXPRESSION,
            },
        },
        ["expression"],
    ),
    "equal": function(
        "Whether two expressions are equal: true (proved), false (with a point), or unknown.",
        {"left": EXPRESSION, "right": EXPRESSION},
        ["left", "right"],
    ),
}
