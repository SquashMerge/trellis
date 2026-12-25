//! `trellis mcp --text-results` (#1825): the whole result in the tool result's text, for MCP
//! clients that show the model only the text.
//!
//! The relay's stdout goes through [`TextResults`], which rewrites each complete line and
//! changes no data. The relay also tells the daemon the mode when it attaches (#1852), which
//! only ends compact Explore pages earlier.
//! A rewritten line is under twice the default line: escaping compact JSON adds one byte to
//! each `"` and `\` and nothing else.
use serde_json::{Value, json};
use std::io::{self, Write};

pub struct TextResults<W> {
    inner: W,
    /// The line written so far, up to its LF.
    line: Vec<u8>,
}

impl<W: Write> TextResults<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            line: Vec::new(),
        }
    }
}

impl<W: Write> Write for TextResults<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let end = bytes.iter().position(|&byte| byte == b'\n');
        let taken = end.map_or(bytes.len(), |at| at + 1);
        self.line.extend_from_slice(&bytes[..taken]);
        if end.is_some() {
            let line = std::mem::take(&mut self.line);
            match rewritten(&line) {
                Some(mut line) => {
                    line.push(b'\n');
                    self.inner.write_all(&line)?;
                }
                None => self.inner.write_all(&line)?,
            }
        }
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The line's text form without its LF, or None for a line that is neither a tool result nor
/// the tool list: it is written as it came.
fn rewritten(line: &[u8]) -> Option<Vec<u8>> {
    let mut message: Value = serde_json::from_slice(line).ok()?;
    let result = message.get_mut("result")?.as_object_mut()?;
    if let Some(envelope) = result.remove("structuredContent") {
        result.insert(
            "content".into(),
            json!([{"type":"text","text":envelope.to_string()}]),
        );
    } else {
        for tool in result.get_mut("tools")?.as_array_mut()? {
            tool.as_object_mut()?.remove("outputSchema");
        }
    }
    serde_json::to_vec(&message).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{tools, wire};

    /// Written in two pieces, as a frame and its LF can be.
    fn through(line: &[u8]) -> Vec<u8> {
        let mut out = TextResults::new(Vec::new());
        let (head, tail) = line.split_at(line.len() / 2);
        out.write_all(head).unwrap();
        out.write_all(tail).unwrap();
        out.inner
    }

    fn line(message: &Value) -> Vec<u8> {
        let mut line = serde_json::to_vec(message).unwrap();
        line.push(b'\n');
        line
    }

    #[test]
    fn other_lines_pass_byte_for_byte() {
        for raw in [
            r#"{"jsonrpc":"2.0", "id":1,"error":{"code":-32602,"message":"Invalid params"}}"#,
            r#"{"jsonrpc":"2.0", "id":1,"result":{"prompts":[]}}"#,
            r#"{"jsonrpc":"2.0", "id":1,"result":{"messages":[{"role":"user","content":{"type":"text","text":"x"}}]}}"#,
            r#"{"jsonrpc":"2.0", "method":"notifications/events/event","params":{"tools":[1]}}"#,
        ] {
            let raw = format!("{raw}\n").into_bytes();
            assert_eq!(through(&raw), raw);
        }
        let mut both = br#"{"id":1}"#.to_vec();
        both.extend_from_slice(b"\n{\"id\":2}\n");
        assert_eq!(through(&both), both, "two lines in one write");
    }

    #[test]
    fn an_answer_at_the_cap_of_quotes_and_backslashes_is_whole_and_under_twice_the_cap() {
        let id = json!(1);
        let message = |fill: usize| {
            let envelope = json!({"schemaVersion":1,"requestId":1,
                "data":{"startLine":1,"endLine":1,"text":"\"\\".repeat(fill)},"truncated":false});
            json!({"jsonrpc":"2.0","id":id,
                "result":tools::result("trellis_read_source", envelope, true)})
        };
        let empty = line(&message(0)).len();
        let fill = (wire::RESPONSE_BYTES - empty) / 4;
        let default = message(fill);
        let default_line = line(&default);
        assert!(default_line.len() + 4 > wire::RESPONSE_BYTES);
        let text_line = through(&default_line);
        assert!(text_line.len() > wire::RESPONSE_BYTES);
        assert!(text_line.len() < 2 * wire::RESPONSE_BYTES);
        let text: Value = serde_json::from_slice(&text_line).unwrap();
        assert!(text["result"].get("structuredContent").is_none());
        let shown = text["result"]["content"][0]["text"].as_str().unwrap();
        let envelope = &default["result"]["structuredContent"];
        assert_eq!(shown, serde_json::to_string(envelope).unwrap());
        assert!(shown.len() < default_line.len());
    }
}
