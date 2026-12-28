"""The printed answer, as text or as `cas-result/1` JSON (front side, no SymPy).

The whole output is at most `TOTAL_CAP` bytes. A result that does not fit is left out whole and
announced as `cut`; a shown result is never shortened. Every complete output counts total and
failed: in `counts`, or in the last line.
"""

import json
import re

SCHEMA = "cas-result/1"
TOTAL_CAP = 24 * 1024
FIELDS = ("text", "kind", "latex", "domain", "note")
CONTROLS = "[\x00-\x1f\x7f-\x9f\u2028\u2029]+"


def shaped(name: str, reply: dict) -> dict:
    """The result of one calculation, with only the fields the format has."""
    if reply.get("ok") is True:
        return {"id": name, "ok": True, **{key: reply[key] for key in FIELDS if key in reply}}
    found = {
        "id": name,
        "ok": False,
        "category": reply.get("category", "crashed"),
        "message": reply.get("message", "crashed: no reply"),
    }
    if "limit" in reply:
        found["limit"] = reply["limit"]
    return found


def line(entry: dict, function: str, latex: bool) -> str:
    """One result on one line."""
    if not entry["ok"]:
        return f"{entry['id']}: {re.sub(CONTROLS, ' ', entry['message'].split(chr(10))[0])}"
    text = entry["text"]
    note = entry.get("note")
    unanswered = None
    if entry["kind"] == "unevaluated":
        unanswered = "UNEVALUATED"
    elif function == "equal" and text == "unknown":
        unanswered, text = "UNKNOWN", ""
    if unanswered is None:
        shown = text
    else:
        shown = f"{unanswered} ({note}) {text}" if note else f"{unanswered} {text}"
    if "domain" in entry:
        shown += f" ({entry['domain']})"
    if note and unanswered is None:
        shown += f"; note: {note}"
    if latex:
        shown += f"; LaTeX: {entry['latex']}"
    return f"{entry['id']}: {re.sub(CONTROLS, ' ', shown).rstrip()}"


def dump(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def size(text: str) -> int:
    return len(text.encode("utf-8", "backslashreplace"))


def cut(entry: dict, needed: int) -> dict:
    advice = "ask for it alone" if needed < TOTAL_CAP else "it is over the output cap by itself"
    return {
        "id": entry["id"],
        "ok": False,
        "category": "cut",
        "message": f"cut: the result is {needed} bytes and does not fit; {advice}",
        "size": needed,
    }


def fitted(entries: list[dict], write, room: int) -> list[tuple[dict, str]]:
    """Each entry as written by `write`, or its `cut` announcement, within `room` bytes (each
    with one byte of separator). The room for every announcement is kept first."""
    stubs = [cut(entry, size(write(entry))) for entry in entries]
    left = room - sum(size(write(stub)) + 1 for stub in stubs)
    found = []
    for entry, stub in zip(entries, stubs, strict=True):
        full = write(entry)
        extra = size(full) - size(write(stub))
        if extra <= left:
            left -= max(extra, 0)
            found.append((entry, full))
        else:
            found.append((stub, write(stub)))
    return found


def render(
    calculations: list[dict],
    replies: list[dict],
    protections: dict,
    *,
    as_json: bool,
    latex: bool,
) -> tuple[str, int]:
    """The whole output and the number of failed calculations."""
    entries = [shaped(c["id"], reply) for c, reply in zip(calculations, replies, strict=True)]
    functions = {c["id"]: c["function"] for c in calculations}
    total = len(entries)

    def write(entry: dict) -> str:
        return dump(entry) if as_json else line(entry, functions[entry["id"]], latex)

    head = {
        "schema": SCHEMA,
        "counts": {"total": total, "answered": total, "failed": total},
        "protections": protections,
        "results": [],
    }
    frame = size(dump(head)) if as_json else 64
    kept = fitted(entries, write, TOTAL_CAP - frame - 1)
    failed = sum(not entry["ok"] for entry, _ in kept)
    if as_json:
        head["counts"] = {"total": total, "answered": total - failed, "failed": failed}
        opening = dump(head)[: -len("]}")]
        return opening + ",".join(text for _, text in kept) + "]}\n", failed
    lines = "".join(text + "\n" for _, text in kept)
    return f"{lines}complete: {total} of {total}, {failed} failed\n", failed
