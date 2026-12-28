use serde_json::Value;

/// One semantic token, with absolute positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub line: u32,
    pub start: u32,
    pub length: u32,
    pub kind: u32,
    pub modifiers: u32,
}

/// Decodes the protocol's relative five-number groups.
#[must_use]
pub fn decode(data: &[u32]) -> Vec<Token> {
    let (mut line, mut start) = (0u32, 0u32);
    data.as_chunks::<5>()
        .0
        .iter()
        .map(|group| {
            if group[0] > 0 {
                line = line.saturating_add(group[0]);
                start = 0;
            }
            start = start.saturating_add(group[1]);
            Token {
                line,
                start,
                length: group[2],
                kind: group[3],
                modifiers: group[4],
            }
        })
        .collect()
}

/// Applies `semanticTokens/full/delta` edits, from the back so earlier offsets stay right.
/// `None` when an edit is out of range.
#[must_use]
pub fn apply_delta(mut data: Vec<u32>, edits: &[Value]) -> Option<Vec<u32>> {
    let number = |value: &Value| value.as_u64().and_then(|n| usize::try_from(n).ok());
    let mut parsed = Vec::new();
    for edit in edits {
        let start = number(&edit["start"])?;
        let delete = number(&edit["deleteCount"])?;
        let insert = match edit.get("data") {
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| number(item).and_then(|n| u32::try_from(n).ok()))
                .collect::<Option<Vec<_>>>()?,
            _ => Vec::new(),
        };
        parsed.push((start, delete, insert));
    }
    parsed.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    for (start, delete, insert) in parsed {
        let end = start.checked_add(delete).filter(|end| *end <= data.len())?;
        data.splice(start..end, insert);
    }
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_specification_example_decodes_and_a_delta_applies_from_the_back() {
        let data = vec![2, 5, 3, 0, 3, 0, 5, 4, 1, 0, 3, 2, 7, 2, 0];
        let tokens = decode(&data);
        assert_eq!(
            tokens.iter().map(|t| (t.line, t.start)).collect::<Vec<_>>(),
            [(2, 5), (2, 10), (5, 2)]
        );
        let edits = [
            serde_json::json!({"start": 0, "deleteCount": 1, "data": [3]}),
            serde_json::json!({"start": 10, "deleteCount": 5}),
        ];
        let out = apply_delta(data.clone(), &edits).unwrap();
        assert_eq!(out.len(), 10);
        assert_eq!(out[0], 3);
        assert_eq!(
            apply_delta(data, &[serde_json::json!({"start": 99, "deleteCount": 1})]),
            None
        );
    }
}
