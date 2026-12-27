"""The entry point: `python -I -B -m imperium_cas`. Not usable yet: see `cli.py`.

The Landlock execute rule is applied by the first statements here, before any other import
and before stdin is read; `tests/cas/test_landlock.py` checks both. Then the command runs.
"""

from imperium_cas.landlock import confine  # noqa: I001 - must stay first

CONFINEMENT = confine()

import sys  # noqa: E402 - after the ruleset, on purpose

from imperium_cas.cli import main  # noqa: E402 - after the ruleset, on purpose
from imperium_cas.landlock import require_confined  # noqa: E402 - after the ruleset, on purpose


def serve() -> None:
    """Check the Landlock record before any read, then run the command."""
    confinement = require_confined()
    raise SystemExit(main(sys.argv[1:], confinement))


if __name__ == "__main__":
    serve()
