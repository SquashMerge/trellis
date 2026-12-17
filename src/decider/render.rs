//! Request rendering: the scorer's raw request (reference `strands_diagram.requests`), its
//! v2 evidence object (`compiler_layer.attach`), the quoted questions (`score.quote_request`)
//! and the grouped prompt text (`brief.evaluate_brief`, style `typedlinks`).

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use super::facts::{Effect, Facts};
use super::{DeciderError, MAX_GOAL_BYTES, MAX_PROMPT_TOKENS, Packet, text};

const CRITERIA_TRUE: &str = "Show this block as a distinct interaction, branch, state change, or outcome needed to explain the diagram goal.";
const CRITERIA_FALSE: &str = "Omit this block or fold it into a more meaningful step because readers can follow the diagram goal without showing it separately.";
const INDEX_MARKER: &str = "\n\nSelectable blocks in source order.";
const SOURCE_MARKER: &str = "The first line shown is line 1.\n\n";
const SHORT: &str = "\nA. false — Omit\nB. true — Keep\nAnswer with the code of one option.";

/// Gemma 4 control token ids the prompt uses (`core/codes.py`).
pub const BOS: u32 = 2;
pub const TURN_OPEN: u32 = 105;
pub const TURN_CLOSE: u32 = 106;

/// The most entries a list fact may hold, and the longest target, in code points.
const MAX_LIST: usize = 256;
const MAX_TARGET_CHARS: usize = 512;
const MAX_UNRESOLVED: u32 = 1024;

/// A block's ID: `B01`, `B02` and so on, in source order.
pub fn block_id(index: usize) -> String {
    format!("B{:02}", index + 1)
}

/// One goal's raw scorer request: the method state, one question per block and the v2
/// evidence, as `build_request` and `attach` make them.
#[derive(Clone, Debug)]
pub struct Request<'p> {
    packet: &'p Packet,
    goal: String,
    facts: Vec<Facts>,
    state: String,
}

impl Packet {
    /// The request for `goal`, with one complete facts entry per block. Facts are checked as
    /// `compiler_layer.validate` checks them.
    pub fn request(&self, goal: &str, facts: Vec<Facts>) -> Result<Request<'_>, DeciderError> {
        if text::strip(goal).is_empty() {
            return Err(DeciderError::Request("empty goal"));
        }
        if goal.len() > MAX_GOAL_BYTES {
            return Err(DeciderError::Bounds("goal bytes"));
        }
        if facts.len() != self.blocks.len() {
            return Err(DeciderError::Request("one facts entry per block"));
        }
        for (i, fact) in facts.iter().enumerate() {
            validate(i, fact)?;
        }
        Ok(Request {
            packet: self,
            goal: goal.to_owned(),
            facts,
            state: self.state(),
        })
    }

    fn state(&self) -> String {
        let mut state = format!(
            "Language {}\nMethod {}\n\nWhole method. {SOURCE_MARKER}{}{INDEX_MARKER} A parent entry can refer to a control or callback header.\n",
            self.language.name(),
            self.symbol,
            self.source
        );
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                state.push('\n');
            }
            let _ = write!(state, "{} · line {}", block_id(i), block.start);
            if block.end != block.start {
                let _ = write!(state, "–{}", block.end);
            }
            if let Some(parent) = block.parent {
                let _ = write!(state, " (inside {})", block_id(parent));
            }
        }
        state
    }
}

fn validate(i: usize, fact: &Facts) -> Result<(), DeciderError> {
    for list in [&fact.depends_on, &fact.controls, &fact.predecessors] {
        if list.len() > MAX_LIST || list.iter().any(|&k| k >= i) || !unique(list) {
            return Err(DeciderError::Request(
                "block references must be unique earlier blocks",
            ));
        }
    }
    if fact.effects.len() > MAX_LIST || !unique(&fact.effects) {
        return Err(DeciderError::Request("effects must be unique"));
    }
    let bad_target = |t: &String| {
        let chars = t.chars().count();
        chars == 0 || chars > MAX_TARGET_CHARS || !t.chars().all(text::is_printable)
    };
    if fact.targets.len() > MAX_LIST
        || fact.targets.iter().any(bad_target)
        || !unique(&fact.targets)
    {
        return Err(DeciderError::Request(
            "targets must be unique printable names",
        ));
    }
    if fact.unresolved > MAX_UNRESOLVED {
        return Err(DeciderError::Request("unresolved count out of range"));
    }
    Ok(())
}

fn unique<T: Ord>(list: &[T]) -> bool {
    let set: std::collections::BTreeSet<&T> = list.iter().collect();
    set.len() == list.len()
}

fn json(s: &str) -> String {
    serde_json::to_string(s).expect("a string serializes")
}

fn id_list(out: &mut String, list: &[usize]) {
    out.push('[');
    for (j, &k) in list.iter().enumerate() {
        if j > 0 {
            out.push(',');
        }
        let _ = write!(out, "\"{}\"", block_id(k));
    }
    out.push(']');
}

fn str_list<'a>(out: &mut String, list: impl IntoIterator<Item = &'a str>) {
    out.push('[');
    for (j, s) in list.into_iter().enumerate() {
        if j > 0 {
            out.push(',');
        }
        out.push_str(&json(s));
    }
    out.push(']');
}

impl Request<'_> {
    /// The number of candidate blocks, one question each.
    pub fn candidates(&self) -> usize {
        self.packet.blocks.len()
    }

    /// The exact state string.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// `state_sha256`: the SHA-256 of the state's UTF-8 bytes, in lowercase hex.
    pub fn state_sha256(&self) -> String {
        hex::encode(Sha256::digest(self.state.as_bytes()))
    }

    fn instructions(&self, i: usize) -> String {
        format!(
            "Diagram goal\n{}\n\nShould block {} be shown as a distinct step?",
            self.goal,
            block_id(i)
        )
    }

    /// The request as one compact JSON line without its newline, with keys in the
    /// reference's order: `state`, `questions` and the v2 `evidence`.
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(self.state.len() * 8);
        out.push_str("{\"state\":");
        out.push_str(&json(&self.state));
        out.push_str(",\"questions\":{");
        for i in 0..self.packet.blocks.len() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "\"{}\":{{\"type\":\"noul\",\"instructions\":{},\"criteria\":{{\"true\":{},\"false\":{}}}}}",
                block_id(i),
                json(&self.instructions(i)),
                json(CRITERIA_TRUE),
                json(CRITERIA_FALSE)
            );
        }
        let _ = write!(
            out,
            "}},\"evidence\":{{\"version\":2,\"state_sha256\":\"{}\",\"nodes\":[",
            self.state_sha256()
        );
        for (i, (block, (syntax, fact))) in self
            .packet
            .blocks
            .iter()
            .zip(self.packet.evidence.iter().zip(&self.facts))
            .enumerate()
        {
            if i > 0 {
                out.push(',');
            }
            let parent = block
                .parent
                .map_or_else(|| "null".to_owned(), |p| format!("\"{}\"", block_id(p)));
            let _ = write!(
                out,
                "{{\"id\":\"{}\",\"start\":{},\"end\":{},\"parent\":{parent},\"kind\":{},\"syntax\":{},\"role\":\"{}\",\"parent_kind\":{},\"header\":{},\"branches\":[",
                block_id(i),
                block.start,
                block.end,
                json(&block.kind),
                json(&block.syntax),
                block.role,
                json(&block.parent_kind),
                json(&block.header)
            );
            for (j, (owner, branch)) in syntax.branches.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let _ = write!(out, "[\"{}\",\"{branch}\"]", block_id(*owner));
            }
            out.push_str("],\"errors\":");
            str_list(&mut out, syntax.errors.iter().copied());
            out.push_str(",\"depends_on\":");
            id_list(&mut out, &fact.depends_on);
            out.push_str(",\"controls\":");
            id_list(&mut out, &fact.controls);
            out.push_str(",\"predecessors\":");
            id_list(&mut out, &fact.predecessors);
            out.push_str(",\"targets\":");
            str_list(&mut out, fact.targets.iter().map(String::as_str));
            out.push_str(",\"effects\":");
            str_list(&mut out, fact.effects.iter().map(|e| Effect::name(*e)));
            let _ = write!(
                out,
                ",\"unresolved\":{},\"exits\":{}}}",
                fact.unresolved, fact.exits
            );
        }
        out.push_str("]}}");
        out
    }

    /// `quote_request`: each question's instructions with its candidate's line range and
    /// quoted source inserted before the question, in block order.
    pub fn quoted(&self) -> Vec<String> {
        let content = self
            .state
            .rsplit_once(INDEX_MARKER)
            .map_or(self.state.as_str(), |(content, _)| content);
        let method = content
            .split_once(SOURCE_MARKER)
            .map_or("", |(_, method)| method);
        let lines = text::splitlines(method);
        let mut quoted = Vec::with_capacity(self.packet.blocks.len());
        for (i, block) in self.packet.blocks.iter().enumerate() {
            let range = lines
                .get(block.start - 1..block.end.min(lines.len()))
                .unwrap_or(&[]);
            let mut excerpt = String::new();
            for line in range.iter().map(|line| text::strip(line)) {
                if line.is_empty() {
                    continue;
                }
                if !excerpt.is_empty() {
                    excerpt.push(' ');
                }
                excerpt.push_str(line);
            }
            if excerpt.chars().count() > 180 {
                excerpt = format!("{}…", text::head(&excerpt, 179));
            }
            let instructions = self.instructions(i);
            let (goal, query) = instructions
                .rsplit_once("\n\n")
                .expect("instructions hold a blank line");
            let location = if block.end == block.start {
                block.start.to_string()
            } else {
                format!("{}–{}", block.start, block.end)
            };
            quoted.push(format!(
                "{goal}\n\nCandidate {}, line {location}\n{excerpt}\n\n{query}",
                block_id(i)
            ));
        }
        quoted
    }

    /// The grouped prompt the scorer's single forward pass reads (`evaluate_brief` with the
    /// release's `typedlinks` style): the state text and one question text per block.
    pub fn prompt(&self) -> Result<Prompt, DeciderError> {
        let unsupported = DeciderError::Request("goal text splits the quoted question");
        let mut rows = Vec::with_capacity(self.packet.blocks.len());
        for (i, text) in self.quoted().iter().enumerate() {
            let key = block_id(i);
            let (goal, rest) = text
                .split_once("\n\nCandidate ")
                .ok_or(unsupported.clone())?;
            let (excerpt, query) = rest.rsplit_once("\n\n").ok_or(unsupported.clone())?;
            if query != format!("Should block {key} be shown as a distinct step?")
                || !excerpt.starts_with(&format!("{key}, line "))
            {
                return Err(unsupported);
            }
            rows.push((goal.to_owned(), format!("Candidate {excerpt}")));
        }
        let goal = rows
            .first()
            .map(|(goal, _)| goal.clone())
            .ok_or(DeciderError::Request("no blocks"))?;
        if rows.iter().any(|(g, _)| *g != goal) {
            return Err(unsupported);
        }
        let base = self
            .state
            .rsplit_once(INDEX_MARKER)
            .map_or(self.state.as_str(), |(base, _)| base);
        let state =
            format!("{base}\n\n{goal}\n\nA. false — {CRITERIA_FALSE}\nB. true — {CRITERIA_TRUE}");
        let blocks = &self.packet.blocks;
        let mut questions = Vec::with_capacity(rows.len());
        for (i, (_, excerpt)) in rows.into_iter().enumerate() {
            let c = &blocks[i];
            let mut excerpt = excerpt;
            if blocks.iter().filter(|t| t.start == c.start).count() > 1 {
                let role = match c.parent {
                    Some(p) => format!("{} of {}", c.role, block_id(p)),
                    None => "top level".to_owned(),
                };
                let header = excerpt.split('\n').next().unwrap_or("").to_owned();
                excerpt = format!(
                    "{header} ({}, {role})\n{}",
                    c.syntax.replace('_', " "),
                    c.header
                );
            }
            let note = self.cue(i);
            if !note.is_empty() {
                excerpt = format!("{excerpt}\n[{note}]");
            }
            questions.push(format!(
                "{goal}\n\n{excerpt}\n\nIs this step part of the requested flow?{SHORT}"
            ));
        }
        Ok(Prompt {
            state: text::strip(&state).to_owned(),
            goal,
            questions,
        })
    }

    /// `method_evidence.cue` in `links` form: the block's error word, its innermost branch
    /// and its last two direct dependencies.
    fn cue(&self, i: usize) -> String {
        let syntax = &self.packet.evidence[i];
        let mut words = Vec::new();
        let flags = &syntax.errors;
        for (flag, word) in [
            ("raise", "error exit"),
            ("handler", "error handling"),
            ("guard", "error check"),
            ("propagate", "propagates error"),
            ("cleanup", "cleanup"),
            ("success", "success"),
        ] {
            if flags.contains(&flag) {
                words.push(word.to_owned());
                break;
            }
        }
        if let Some(&(key, role)) = syntax.branches.last()
            && role != "after_exit"
        {
            words.push(format!("{role} {}", block_id(key)));
        }
        let depends = &self.facts[i].depends_on;
        if !depends.is_empty() {
            let last: Vec<String> = depends[depends.len().saturating_sub(2)..]
                .iter()
                .map(|&k| block_id(k))
                .collect();
            words.push(format!("uses {}", last.join(",")));
        }
        words.join(" | ")
    }
}

/// The grouped prompt text of one goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// The state text inside `<state>`: the method, the goal and the rubric, stripped.
    pub state: String,
    /// `Diagram goal\n` and the goal: the prefix every question starts with.
    pub goal: String,
    /// One question text per block, in block order.
    pub questions: Vec<String>,
}

/// A prompt as token ids: the shared state, then one suffix per question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tokens {
    pub state: Vec<u32>,
    /// The state's length before the questions' shared goal prefix was moved into it, when
    /// any was moved.
    pub method_tokens: Option<usize>,
    pub questions: Vec<Vec<u32>>,
}

impl Prompt {
    /// The token ids the forward pass reads. `encode` tokenizes plain text without special
    /// tokens; control tokens are added by id, and each run of text between them is encoded
    /// once (`core.prompt.encode`). The goal prefix every question shares moves into the
    /// state, as `evaluate_brief` moves it.
    ///
    /// A prompt past [`MAX_PROMPT_TOKENS`], counting the state and every question, is a
    /// [`DeciderError::Bounds`] failure, converted into the encoder's error type.
    pub fn tokens<E: From<DeciderError>>(
        &self,
        mut encode: impl FnMut(&str) -> Result<Vec<u32>, E>,
    ) -> Result<Tokens, E> {
        let mut state = vec![BOS, TURN_OPEN];
        let body = if self.state.is_empty() {
            "user\n<state>\n</state>\n".to_owned()
        } else {
            format!("user\n<state>\n{}\n</state>\n", self.state)
        };
        state.extend(encode(&body)?);
        let mut questions = Vec::with_capacity(self.questions.len());
        for text in &self.questions {
            let mut ids = encode(text)?;
            ids.push(TURN_CLOSE);
            ids.extend(encode("\n")?);
            ids.push(TURN_OPEN);
            ids.extend(encode("model\n")?);
            questions.push(ids);
        }
        let boundary = state.len();
        let prefix = encode(&format!("{}\n\n", self.goal))?;
        let mut count = 0;
        for (i, &token) in prefix.iter().enumerate() {
            if !questions.iter().all(|q| q.len() > i + 1 && q[i] == token) {
                break;
            }
            count += 1;
        }
        if let Some(first) = questions.first() {
            state.extend_from_slice(&first[..count]);
        }
        for q in &mut questions {
            q.drain(..count);
        }
        let total = state.len() + questions.iter().map(Vec::len).sum::<usize>();
        if total > MAX_PROMPT_TOKENS {
            return Err(DeciderError::Bounds("prompt tokens").into());
        }
        Ok(Tokens {
            method_tokens: (state.len() > boundary).then_some(boundary),
            state,
            questions,
        })
    }
}
