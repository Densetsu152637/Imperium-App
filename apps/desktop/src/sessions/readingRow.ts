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

/** The first row that starts in view, else the one that fills the view from above. */
export function readingRow(transcript: HTMLElement): ReadingRow | null {
  const rows = rowsOf(transcript);
  const top = transcript.getBoundingClientRect().top;
  let index = rows.findIndex((row) => row.getBoundingClientRect().top >= top);
  if (index < 0) index = rows.length - 1;
  const row = rows[index];
  if (!row) return null;
  const text = row.textContent ?? "";
  const nth = rows.slice(0, index).filter((other) => alike(other, row.tagName, text)).length;
  return { tag: row.tagName, text, nth, offset: row.getBoundingClientRect().top - top };
}

/** Scrolls so that the row is where it was in the view, if it is there (yet); whether that moved the view. */
export function showRow(transcript: HTMLElement, place: ReadingRow): boolean {
  const row = rowsOf(transcript).filter((other) => alike(other, place.tag, place.text))[place.nth];
  if (!row) return false;
  const moved = row.getBoundingClientRect().top - transcript.getBoundingClientRect().top - place.offset;
  if (Math.abs(moved) < 1) return false;
  transcript.scrollTop += moved;
  return true;
}
