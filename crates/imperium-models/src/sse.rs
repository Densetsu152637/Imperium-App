//! Incremental parsing of `text/event-stream` bodies into `data:` payloads.

/// Splits a byte stream into the payloads of `data:` lines. Feed chunks as they arrive;
/// partial lines are kept until their newline arrives.
#[derive(Debug, Default)]
pub struct DataLines {
    pending: Vec<u8>,
}

impl DataLines {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut payloads = Vec::new();
        // Scan each incoming byte once. Only a line split across chunks needs buffering.
        for part in chunk.split_inclusive(|&byte| byte == b'\n') {
            if !part.ends_with(b"\n") {
                self.pending.extend_from_slice(part);
                break;
            }
            let bytes = if self.pending.is_empty() {
                part
            } else {
                self.pending.extend_from_slice(part);
                &self.pending
            };
            let line = String::from_utf8_lossy(bytes);
            if let Some(data) = line.trim_end_matches(['\n', '\r']).strip_prefix("data:") {
                payloads.push(data.trim_start().to_string());
            }
            self.pending.clear();
        }
        payloads
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_split_across_chunks_are_reassembled() {
        let mut lines = DataLines::default();
        assert!(lines.push(b"data: {\"a\"").is_empty());
        assert_eq!(
            lines.push(b":1}\r\n\r\n: comment\ndata: [DONE]\n"),
            ["{\"a\":1}", "[DONE]"]
        );
    }

    #[test]
    fn every_chunk_boundary_preserves_payloads_and_partial_tail() {
        let input = b": comment\r\ndata:\t\xc3\xa9 \r\ndata:\xff\n\ndata:\ndata: tail";
        for at in 0..=input.len() {
            let mut lines = DataLines::default();
            let mut data = lines.push(&input[..at]);
            data.extend(lines.push(&input[at..]));
            assert_eq!(data, ["\u{e9} ", "\u{fffd}", ""], "split at {at}");
            assert_eq!(lines.push(b"\n"), ["tail"]);
        }
    }

    #[test]
    fn many_lines_and_bytewise_chunks_agree() {
        let input = b"data: one\ndata: two\r\n".repeat(2048);
        let expected = ["one", "two"].repeat(2048);
        assert_eq!(DataLines::default().push(&input), expected);
        let mut lines = DataLines::default();
        let data: Vec<_> = input
            .chunks(1)
            .flat_map(|chunk| lines.push(chunk))
            .collect();
        assert_eq!(data, expected);
    }
}
