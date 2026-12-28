// The row a reader is at in a scrolling transcript, found again after the view is rebuilt. A pixel
// offset alone drifts when rows above get their final height late and the browser does not anchor
// the scroll (WebKit).

/** The elements that read as one row of a transcript. */
const BLOCKS = "p, li, pre, h1, h2, h3, h4, h5, h6, tr, summary";

/** A row, told by its tag, its text and which of the alike it is, and where its top was in the view. */
export type ReadingRow = { tag: string; text: string; nth: number; offset: number };

const rowsOf = (transcript: HTMLElement): HTMLElement[] =>
  Array.from(transcript.querySelectorAll<HTMLElement>(`:scope > *, ${BLOCKS}`)).filter(
    (row) => row.querySelector(BLOCKS) === null && row.getClientRects().length > 0,
  );

const alike = (row: HTMLElement, tag: string, text: string) => row.tagName === tag && row.textContent === text;

/**
 * Where a row's top is in the view as laid out: without the few pixels an item is still shifted by
 * while it rises into the transcript (`rise-in`), which would be kept as part of the place.
 */
function topOf(transcript: HTMLElement, row: HTMLElement): number {
  let item = row;
  while (item.parentElement && item.parentElement !== transcript) item = item.parentElement;
  const rise = new DOMMatrix(getComputedStyle(item).transform).m42;
  return row.getBoundingClientRect().top - rise - transcript.getBoundingClientRect().top;
}

/** The first row that starts in view, else the one that fills the view from above. */
export function readingRow(transcript: HTMLElement): ReadingRow | null {
  const rows = rowsOf(transcript);
  let index = rows.findIndex((row) => topOf(transcript, row) >= 0);
  if (index < 0) index = rows.length - 1;
  const row = rows[index];
  if (!row) return null;
  const text = row.textContent ?? "";
  const nth = rows.slice(0, index).filter((other) => alike(other, row.tagName, text)).length;
  return { tag: row.tagName, text, nth, offset: topOf(transcript, row) };
}

/** Scrolls so that the row is where it was in the view, if it is there (yet); whether that moved the view. */
export function showRow(transcript: HTMLElement, place: ReadingRow): boolean {
  const row = rowsOf(transcript).filter((other) => alike(other, place.tag, place.text))[place.nth];
  if (!row) return false;
  const moved = topOf(transcript, row) - place.offset;
  if (Math.abs(moved) < 1) return false;
  // At once, whatever the stylesheet says about smooth scrolling.
  transcript.scrollBy({ top: moved, behavior: "instant" });
  return true;
}
