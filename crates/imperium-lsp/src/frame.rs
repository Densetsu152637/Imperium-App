use std::io::{Error, ErrorKind, Result};

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest message read; a longer one ends the connection.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const MAX_HEADER: u64 = 8 * 1024;

fn invalid(why: &str) -> Error {
    Error::new(ErrorKind::InvalidData, why.to_owned())
}

/// Reads one framed message.
///
/// # Errors
/// On a closed stream, a malformed header, or a message over [`MAX_MESSAGE`].
pub async fn read_message<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Value> {
    let mut length = None;
    let mut header = 0u64;
    loop {
        let mut line = String::new();
        let read = (&mut *reader)
            .take(MAX_HEADER - header)
            .read_line(&mut line)
            .await?;
        header += read as u64;
        if read == 0 || !line.ends_with('\n') {
            return Err(invalid(
                "the server closed the stream or sent a long header",
            ));
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.ok_or_else(|| invalid("no content length"))?;
    if length > MAX_MESSAGE {
        return Err(invalid("the server sent a message over 16 MiB"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(|_| invalid("the server sent invalid JSON"))
}

/// Writes one framed message.
///
/// # Errors
/// When the stream cannot be written.
pub async fn write_message<W: AsyncWrite + Unpin>(writer: &mut W, message: &Value) -> Result<()> {
    let body = message.to_string();
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(body.as_bytes()).await?;
    writer.flush().await
}
