//! Reading a `blob:` file a page offered, which only the page's own origin can read. The bytes
//! are read in the current tab's isolated world (the page's scripts cannot change what it does),
//! in chunks, up to the download limit.

use serde_json::Value;
use url::Url;

use super::session::Browser;

/// Added to every new document: pages revoke a blob URL as soon as they have clicked it, so the
/// revocation waits long enough for the user to be asked about saving it.
pub(super) const KEEP_BLOBS: &str = "(() => { const revoke = URL.revokeObjectURL.bind(URL); \
    URL.revokeObjectURL = (url) => { setTimeout(() => revoke(url), 60000); }; })()";

const CHUNK: u64 = 256 * 1024;

const GONE: &str = "the page no longer has that file (it was revoked, or the tab moved on); \
    start the download on the page again";

impl Browser {
    /// The bytes and type of `url`, a `blob:` download the current tab's page reported and the
    /// browser refused. Anything else is refused. The page's sizes and types are claims: what is
    /// read is counted against `max_bytes` as it arrives.
    pub(super) async fn read_blob(
        &mut self,
        url: &str,
        max_bytes: u64,
    ) -> Result<(String, Vec<u8>), String> {
        if !self.has_pending(url) {
            return Err(
                "only a blob: URL that the page reported as a refused download can be saved".into(),
            );
        }
        let (_, page) = self.active_page().await?;
        let origin = |text: &str| Url::parse(text).ok().map(|url| url.origin());
        if origin(url).is_none_or(|blob| Some(blob) != origin(&page)) {
            return Err(
                "that file belongs to another page than the current tab; switch to its tab".into(),
            );
        }
        let quoted = Value::from(url).to_string();
        let too_big = || {
            format!(
                "the file is larger than the {max_bytes} bytes allowed (web.download_max_mb); \
                 nothing was saved"
            )
        };
        let held = self
            .evaluate(&format!(
                "(async () => {{ const blob = await (await fetch({quoted})).blob(); \
                 globalThis.__imperiumBlob = blob; \
                 return {{ size: blob.size, type: blob.type }}; }})()"
            ))
            .await
            .map_err(|_| GONE.to_string())?;
        let size = held["size"].as_u64().ok_or(GONE)?;
        if size > max_bytes {
            return Err(too_big());
        }
        let kind = held["type"].as_str().unwrap_or_default().to_string();
        let mut bytes = Vec::new();
        while (bytes.len() as u64) < size {
            let from = bytes.len() as u64;
            // One character per byte.
            let chunk = self
                .call_chunk(from, from + CHUNK)
                .await
                .map_err(|_| GONE.to_string())?;
            let before = bytes.len();
            for byte in chunk.chars() {
                bytes.push(u8::try_from(u32::from(byte)).map_err(|_| GONE)?);
            }
            if bytes.len() == before {
                return Err(GONE.into());
            }
            if bytes.len() as u64 > max_bytes {
                return Err(too_big());
            }
        }
        let _ = self.evaluate("delete globalThis.__imperiumBlob").await;
        Ok((kind, bytes))
    }

    async fn call_chunk(&mut self, from: u64, to: u64) -> Result<String, String> {
        let value = self
            .evaluate(&format!(
                "(async () => {{ const part = new Uint8Array(await \
                 globalThis.__imperiumBlob.slice({from}, {to}).arrayBuffer()); \
                 let text = ''; \
                 for (let i = 0; i < part.length; i += 8192) \
                 text += String.fromCharCode.apply(null, part.subarray(i, i + 8192)); \
                 return text; }})()"
            ))
            .await?;
        value
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| GONE.into())
    }
}
