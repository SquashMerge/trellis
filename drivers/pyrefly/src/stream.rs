//! The SCIP stream Pyrefly's writer produces, taken apart and put back together.
//!
//! `ScipWriter` writes a stream of `Index` messages that a reader merges into one: first the
//! metadata, then one message per document (in path order), then the external symbols. Each is a
//! single length-delimited top-level field, so the stream is a plain sequence of fields 1, 2 and
//! 3. The driver replaces the metadata (Trellis names the project root, as for every resident
//! driver) and, for a delta, keeps only the documents it re-emits.

use anyhow::{Result, bail};
use protobuf::Message as _;
use scip::types::{Index, Metadata, TextEncoding, ToolInfo};

/// `Index.metadata`, `Index.documents` and `Index.external_symbols`, as length-delimited fields.
const METADATA: u8 = (1 << 3) | 2;
const DOCUMENT: u8 = (2 << 3) | 2;
const EXTERNAL_SYMBOL: u8 = (3 << 3) | 2;

/// The parts of a writer's stream.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// Each document's path and its `Document` message bytes, in stream order.
    pub documents: Vec<(String, Vec<u8>)>,
    /// Everything after the documents (the external symbols), as written.
    pub tail: Vec<u8>,
}

fn varint(bytes: &[u8], at: &mut usize) -> Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let Some(&byte) = bytes.get(*at) else {
            bail!("truncated SCIP stream");
        };
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    bail!("malformed SCIP varint")
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// One length-delimited field at `at`: its tag byte and payload range.
fn field(bytes: &[u8], at: &mut usize) -> Result<(u8, std::ops::Range<usize>)> {
    let tag = *bytes
        .get(*at)
        .ok_or_else(|| anyhow::anyhow!("truncated SCIP stream"))?;
    *at += 1;
    if tag & 7 != 2 {
        bail!("unexpected SCIP field tag {tag}");
    }
    let length = usize::try_from(varint(bytes, at)?)?;
    let end = at
        .checked_add(length)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| anyhow::anyhow!("truncated SCIP stream"))?;
    let range = *at..end;
    *at = end;
    Ok((tag, range))
}

/// A `Document` message's `relative_path` (field 1; protobuf writes `language`, field 4, first,
/// in the order `scip.proto` declares them).
fn relative_path(document: &[u8]) -> Result<String> {
    let mut at = 0;
    while at < document.len() {
        let key = varint(document, &mut at)?;
        let (number, wire) = (key >> 3, key & 7);
        match wire {
            0 => {
                varint(document, &mut at)?;
            }
            1 | 5 => at += if wire == 1 { 8 } else { 4 },
            2 => {
                let length = usize::try_from(varint(document, &mut at)?)?;
                let end = at
                    .checked_add(length)
                    .filter(|end| *end <= document.len())
                    .ok_or_else(|| anyhow::anyhow!("truncated SCIP document"))?;
                if number == 1 {
                    return Ok(String::from_utf8(document[at..end].to_vec())?);
                }
                at = end;
            }
            _ => bail!("unexpected SCIP wire type {wire}"),
        }
    }
    bail!("SCIP document without a relative_path")
}

/// Split a writer's stream: one leading metadata field, the documents, then the rest.
pub fn split(bytes: &[u8]) -> Result<Parts> {
    let mut at = 0;
    let (tag, _) = field(bytes, &mut at)?;
    if tag != METADATA {
        bail!("SCIP stream does not start with its metadata");
    }
    let mut parts = Parts::default();
    while at < bytes.len() {
        let start = at;
        let (tag, range) = field(bytes, &mut at)?;
        match tag {
            DOCUMENT => {
                let document = bytes[range].to_vec();
                parts.documents.push((relative_path(&document)?, document));
            }
            EXTERNAL_SYMBOL => {
                parts.tail.extend_from_slice(&bytes[start..]);
                break;
            }
            other => bail!("unexpected SCIP field tag {other}"),
        }
    }
    Ok(parts)
}

/// The metadata message `ScipWriter::new` writes, with Trellis's project root.
pub fn metadata(project_root: &str, version: &str) -> Result<Vec<u8>> {
    Ok(Index {
        metadata: Some(Metadata {
            project_root: project_root.to_owned(),
            tool_info: Some(ToolInfo {
                name: "scip-pyrefly".to_owned(),
                version: version.to_owned(),
                ..Default::default()
            })
            .into(),
            text_document_encoding: TextEncoding::UTF8.into(),
            ..Default::default()
        })
        .into(),
        ..Default::default()
    }
    .write_to_bytes()?)
}

/// An index: the metadata, `documents` in the order given, then `tail`.
pub fn join<'a>(
    metadata: &[u8],
    documents: impl IntoIterator<Item = &'a [u8]>,
    tail: &[u8],
) -> Vec<u8> {
    let mut out = metadata.to_vec();
    for document in documents {
        out.push(DOCUMENT);
        put_varint(&mut out, document.len() as u64);
        out.extend_from_slice(document);
    }
    out.extend_from_slice(tail);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use scip::types::{Document, Index, SymbolInformation};

    fn stream(root: &str, paths: &[&str], external: bool) -> Vec<u8> {
        let mut out = metadata(root, "1.0").unwrap();
        for path in paths {
            out.extend(
                Index {
                    documents: vec![Document {
                        relative_path: (*path).to_owned(),
                        language: "python".to_owned(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }
                .write_to_bytes()
                .unwrap(),
            );
        }
        if external {
            out.extend(
                Index {
                    external_symbols: vec![SymbolInformation {
                        symbol: "s".to_owned(),
                        documentation: vec!["d".to_owned()],
                        ..Default::default()
                    }],
                    ..Default::default()
                }
                .write_to_bytes()
                .unwrap(),
            );
        }
        out
    }

    /// Splitting and joining again with the same metadata gives back the writer's bytes, and a
    /// reader merges the joined stream into the same index.
    #[test]
    fn split_then_join_is_the_identity() {
        let bytes = stream("file:///w/", &["a.py", "b/c.py"], true);
        let parts = split(&bytes).unwrap();
        assert_eq!(
            parts
                .documents
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>(),
            ["a.py", "b/c.py"]
        );
        let joined = join(
            &metadata("file:///w/", "1.0").unwrap(),
            parts.documents.iter().map(|(_, d)| d.as_slice()),
            &parts.tail,
        );
        assert_eq!(joined, bytes);
        let merged = Index::parse_from_bytes(&joined).unwrap();
        assert_eq!(merged.documents.len(), 2);
        assert_eq!(merged.external_symbols.len(), 1);
    }

    #[test]
    fn the_project_root_is_replaced() {
        let bytes = stream("file:///server/worktree/", &["a.py"], false);
        let parts = split(&bytes).unwrap();
        let joined = join(
            &metadata("file:///run/worktree", "1.0").unwrap(),
            parts.documents.iter().map(|(_, d)| d.as_slice()),
            &parts.tail,
        );
        let index = Index::parse_from_bytes(&joined).unwrap();
        assert_eq!(index.metadata.project_root, "file:///run/worktree");
        assert_eq!(index.metadata.tool_info.name, "scip-pyrefly");
        assert_eq!(index.documents[0].relative_path, "a.py");
    }

    #[test]
    fn a_stream_without_metadata_or_truncated_is_refused() {
        let bytes = stream("file:///w/", &["a.py"], false);
        let parts = split(&bytes).unwrap();
        assert!(
            split(&join(
                &[],
                parts.documents.iter().map(|(_, d)| d.as_slice()),
                &[]
            ))
            .is_err()
        );
        assert!(split(&bytes[..bytes.len() - 1]).is_err());
        assert!(split(&[]).is_err());
    }
}
