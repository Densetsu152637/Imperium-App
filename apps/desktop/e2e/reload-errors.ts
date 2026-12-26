// The one console error a reload may cause (#844). WebKit reads a Blob by loading an internal
// `blob:` URL of the page's origin; a reload cancels a read that is under way and WebKit reports
// "Cannot load blob:<url> due to access control checks." Not reproduced on Windows, so the reader is
// inferred from the code: the app reads blobs only for the
// backdrop's picture (src/app/backdrop/picture.ts, in the window and in its worker) and makes no
// state to wait for, so the message is allowed, and only: in WebKit, with this text, between the
// start of a reload made with `reloadPage` and that page being loaded again. At any other moment,
// in any other engine, it is an error like every other.

const CANCELLED_BLOB = /^Cannot load blob:\s?\S+ due to access control checks\.?$/;

/** The pages whose reload has started and has not finished. */
const reloading = new WeakSet<object>();

/** Reloads the page; until it has loaded again, `cancelledByReload` knows of it. */
export async function reloadPage(page: { reload(): Promise<unknown> }): Promise<void> {
  reloading.add(page);
  try {
    await page.reload();
  } finally {
    reloading.delete(page);
  }
}

/** Whether this console error is WebKit's report of a blob read that the page's reload cancelled. */
export const cancelledByReload = (page: object, browserName: string, text: string): boolean =>
  browserName === "webkit" && reloading.has(page) && CANCELLED_BLOB.test(text.replace(/^Error: /, ""));
