//! The Strands diagram decider's packet builder (design: `docs/design/strands-decider-integration.md`,
//! slice 1).
//!
//! Everything before the model: a method's text, its candidate blocks, their syntax
//! evidence and syntax-only facts, and the exact scorer request and prompt text for one
//! goal. It ports the reference's `diagram_syntax`, `method_evidence`, `compiler_layer`,
//! `strands_diagram.requests`, `score.quote_request` and `brief` on the same tree-sitter
//! grammars, so the inputs it builds are byte-identical to the reference's. No model runs
//! here.
//!
//! Method text is untrusted repository content: it is bounded before parsing, the parse is
//! held to measurement's parse-work budget, and every failure is a typed [`DeciderError`].

mod facts;
#[cfg(test)]
mod parity_tests;
mod render;
mod segment;
mod text;

pub use facts::{Effect, Facts};
pub use render::{BOS, Prompt, Request, TURN_CLOSE, TURN_OPEN, Tokens, block_id};
pub use segment::method_text;

/// The longest method the decider takes, in UTF-8 bytes and in lines (design note, input
/// bounds).
pub const MAX_METHOD_BYTES: usize = 32 * 1024;
pub const MAX_METHOD_LINES: usize = 400;
/// The most candidate blocks one method may have.
pub const MAX_BLOCKS: usize = 96;
/// The longest goal, in UTF-8 bytes (design note: a goal is 1–500 bytes).
pub const MAX_GOAL_BYTES: usize = 500;
/// The most tokens the state and all questions of one prompt may hold together.
pub const MAX_PROMPT_TOKENS: usize = 8192;

/// A language the decider was trained on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Java,
    TypeScript,
    /// TypeScript in a `.tsx` document: parsed with the TSX grammar, labelled `typescript`.
    Tsx,
    JavaScript,
    Python,
    Go,
}

impl Language {
    /// The language by name or the reference's aliases (`rs`, `py`, `ts`, `js`, `golang`, …).
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim().to_lowercase();
        Some(match name.trim_start_matches('.') {
            "rust" | "rs" => Language::Rust,
            "java" => Language::Java,
            "typescript" | "ts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "javascript" | "js" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
            "python" | "py" => Language::Python,
            "go" | "golang" => Language::Go,
            _ => return None,
        })
    }

    /// The name the state's `Language` line carries.
    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::Java => "java",
            Language::TypeScript | Language::Tsx => "typescript",
            Language::JavaScript => "javascript",
            Language::Python => "python",
            Language::Go => "go",
        }
    }

    /// The parser dialect for a document at `path`: TypeScript in a `.tsx` file parses as
    /// TSX, as the native indexer chooses its grammar (`indexer_ts::grammar`). Method text
    /// and the packet must both be parsed with the dialect this returns.
    pub fn for_path(self, path: &str) -> Self {
        match self {
            Language::TypeScript | Language::Tsx if path.ends_with(".tsx") => Language::Tsx,
            Language::Tsx => Language::TypeScript,
            other => other,
        }
    }
}

/// Why a method or request cannot be built. None is a partial result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeciderError {
    /// The method is past an input bound, or its parse past the parse-work or depth bound.
    Bounds(&'static str),
    /// The method does not parse as one complete function or method.
    Parse(&'static str),
    /// The method's blocks or lines do not form a valid candidate index.
    Index(&'static str),
    /// The goal or facts are not a valid request.
    Request(&'static str),
}

impl std::fmt::Display for DeciderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeciderError::Bounds(what) => write!(f, "method beyond the decider's bounds: {what}"),
            DeciderError::Parse(what) => write!(f, "method does not parse: {what}"),
            DeciderError::Index(what) => write!(f, "invalid candidate index: {what}"),
            DeciderError::Request(what) => write!(f, "invalid decider request: {what}"),
        }
    }
}

impl std::error::Error for DeciderError {}

/// A candidate block: its ID is [`block_id`] of its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// One-based inclusive method lines.
    pub start: usize,
    pub end: usize,
    /// The nearest emitted owner, by index.
    pub parent: Option<usize>,
}

/// One method's goal-independent packet: its source, candidate blocks and syntax evidence.
#[derive(Clone, Debug)]
pub struct Packet {
    language: Language,
    symbol: String,
    /// The method's lines joined with LF, as the state carries it.
    source: String,
    blocks: Vec<segment::SyntaxBlock>,
    evidence: Vec<facts::SyntaxEvidence>,
    syntax_facts: Vec<Facts>,
}

impl Packet {
    /// Parse `method` and build its candidate blocks and syntax evidence.
    pub fn build(language: Language, symbol: &str, method: &str) -> Result<Self, DeciderError> {
        if method.len() > MAX_METHOD_BYTES {
            return Err(DeciderError::Bounds("method bytes"));
        }
        let lines = text::splitlines(method);
        if lines.len() > MAX_METHOD_LINES {
            return Err(DeciderError::Bounds("method lines"));
        }
        if lines.is_empty() {
            return Err(DeciderError::Index("empty method"));
        }
        let source = lines.join("\n");
        // The reference segments the method as given and derives evidence from the joined
        // state source; both must give the same candidate index (`diagram_syntax.align`).
        let extracted = segment::extract(language, &source)?;
        if source != method {
            let given = segment::extract(language, method)?;
            let index = |blocks: &[segment::SyntaxBlock]| -> Vec<(usize, usize, Option<usize>)> {
                blocks.iter().map(|b| (b.start, b.end, b.parent)).collect()
            };
            if index(&given.blocks) != index(&extracted.blocks) {
                return Err(DeciderError::Index("blocks differ after joining lines"));
            }
        }
        if extracted.blocks.is_empty() {
            return Err(DeciderError::Index("no candidate blocks"));
        }
        let state_lines = text::splitlines(&source);
        let mut previous = 0;
        for block in &extracted.blocks {
            if block.start < previous
                || !(1 <= block.start && block.start <= block.end && block.end <= lines.len())
                || block.end > state_lines.len()
            {
                return Err(DeciderError::Index("block lines"));
            }
            previous = block.start;
            let excerpt = text::collapse(&state_lines[block.start - 1..block.end].join(" "));
            if block.header.is_empty() || !excerpt.contains(&block.header) {
                return Err(DeciderError::Index("header outside its lines"));
            }
            let tag = |s: &str| {
                let mut chars = s.chars();
                chars
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && s.len() <= 96
                    && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            };
            if !tag(&block.kind) || !tag(&block.syntax) || !tag(&block.parent_kind) {
                return Err(DeciderError::Index("syntax kind"));
            }
        }
        let evidence = facts::link(&extracted.blocks, &extracted.symbols);
        let syntax_facts = facts::syntax_facts(&extracted, &evidence);
        Ok(Self {
            language,
            symbol: symbol.to_owned(),
            source,
            blocks: extracted.blocks,
            evidence,
            syntax_facts,
        })
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// The candidate blocks in source order.
    pub fn blocks(&self) -> Vec<Block> {
        self.blocks
            .iter()
            .map(|b| Block {
                start: b.start,
                end: b.end,
                parent: b.parent,
            })
            .collect()
    }

    /// The seven fields from syntax alone: the syntax def/use `depends_on`, structural
    /// `controls` and `exits`, and empty `targets`, `effects`, `predecessors` and
    /// `unresolved`.
    pub fn syntax_facts(&self) -> Vec<Facts> {
        self.syntax_facts.clone()
    }

    /// The reference's syntax-fallback facts: the syntax def/use `depends_on` with the other
    /// six fields empty, as the release's ablation supplies them.
    pub fn syntax_fallback(&self) -> Vec<Facts> {
        self.syntax_facts
            .iter()
            .map(|f| Facts {
                depends_on: f.depends_on.clone(),
                ..Facts::default()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const METHOD: &str = "fn charge(&self, order: &Order) -> Result<Receipt, Error> {\n    let total = order.total();\n    if total == 0 {\n        return Err(Error::Empty);\n    }\n    let receipt = self.gateway.capture(total)?;\n    self.ledger.post(&receipt);\n    Ok(receipt)\n}";

    #[test]
    fn requests_render_the_reference_state_and_questions() {
        let packet = Packet::build(Language::Rust, "Billing::charge", METHOD).unwrap();
        let request = packet
            .request("Show how a charge is posted.", packet.syntax_fallback())
            .unwrap();
        let state = request.state();
        assert!(state.starts_with(
            "Language rust\nMethod Billing::charge\n\nWhole method. The first line shown is line 1.\n\nfn charge("
        ));
        assert!(state.ends_with(
            "Selectable blocks in source order. A parent entry can refer to a control or callback header.\nB01 · line 2\nB02 · line 3\nB03 · line 4 (inside B02)\nB04 · line 6\nB05 · line 7\nB06 · line 8"
        ));
        let line = request.to_json();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        let questions = value["questions"].as_object().unwrap();
        assert_eq!(
            questions.keys().cloned().collect::<Vec<_>>(),
            ["B01", "B02", "B03", "B04", "B05", "B06"]
        );
        assert_eq!(
            questions["B03"]["instructions"],
            "Diagram goal\nShow how a charge is posted.\n\nShould block B03 be shown as a distinct step?"
        );
        let nodes = value["evidence"]["nodes"].as_array().unwrap();
        assert_eq!(value["evidence"]["state_sha256"], request.state_sha256());
        assert_eq!(nodes[2]["parent"], "B02");
        assert_eq!(nodes[2]["branches"], serde_json::json!([["B02", "then"]]));
        assert_eq!(nodes[3]["depends_on"], serde_json::json!(["B01"]));
        assert_eq!(nodes[3]["targets"], serde_json::json!([]));
        assert!(line.contains("\"unresolved\":0,\"exits\":false}"));
        // Keys in the reference's order.
        assert!(line.contains(
            "{\"id\":\"B01\",\"start\":2,\"end\":2,\"parent\":null,\"kind\":\"let_declaration\",\"syntax\":\"let_declaration\",\"role\":\"root\",\"parent_kind\":\"method\",\"header\":\"let total = order.total();\",\"branches\":[],\"errors\":[],\"depends_on\":[],\"controls\":[],\"predecessors\":[],\"targets\":[],\"effects\":[],\"unresolved\":0,\"exits\":false}"
        ));
    }

    #[test]
    fn quoted_and_prompt_text_follow_the_scorer() {
        let packet = Packet::build(Language::Rust, "Billing::charge", METHOD).unwrap();
        let request = packet
            .request("Show the charge.", packet.syntax_fallback())
            .unwrap();
        let quoted = request.quoted();
        assert_eq!(
            quoted[2],
            "Diagram goal\nShow the charge.\n\nCandidate B03, line 4\nreturn Err(Error::Empty);\n\nShould block B03 be shown as a distinct step?"
        );
        let prompt = request.prompt().unwrap();
        assert_eq!(prompt.goal, "Diagram goal\nShow the charge.");
        assert!(prompt.state.ends_with(
            "Ok(receipt)\n}\n\nDiagram goal\nShow the charge.\n\nA. false — Omit this block or fold it into a more meaningful step because readers can follow the diagram goal without showing it separately.\nB. true — Show this block as a distinct interaction, branch, state change, or outcome needed to explain the diagram goal."
        ));
        assert_eq!(
            prompt.questions[2],
            "Diagram goal\nShow the charge.\n\nCandidate B03, line 4\nreturn Err(Error::Empty);\n[error exit | then B02]\n\nIs this step part of the requested flow?\nA. false — Omit\nB. true — Keep\nAnswer with the code of one option."
        );
        assert!(prompt.questions[3].contains("\n[propagates error | uses B01]\n"));
    }

    #[test]
    fn tokens_move_the_shared_goal_prefix_into_the_state() {
        let prompt = Prompt {
            state: "s".to_owned(),
            goal: "g".to_owned(),
            questions: vec!["g\n\nq1".to_owned(), "g\n\nq2".to_owned()],
        };
        // One id per byte stands in for a tokenizer.
        let encode = |s: &str| Ok::<_, DeciderError>(s.bytes().map(u32::from).collect());
        let tokens = prompt.tokens(encode).unwrap();
        let head: Vec<u32> = [BOS, TURN_OPEN]
            .into_iter()
            .chain("user\n<state>\ns\n</state>\n".bytes().map(u32::from))
            .collect();
        assert_eq!(tokens.method_tokens, Some(head.len()));
        assert_eq!(&tokens.state[..head.len()], head.as_slice());
        assert_eq!(&tokens.state[head.len()..], &[103, 10, 10]);
        let tail: Vec<u32> = [u32::from(b'q'), u32::from(b'1'), TURN_CLOSE, 10, TURN_OPEN]
            .into_iter()
            .chain("model\n".bytes().map(u32::from))
            .collect();
        assert_eq!(tokens.questions[0], tail);
    }

    #[test]
    fn prompts_past_the_token_bound_are_refused() {
        let encode = |s: &str| Ok::<_, DeciderError>(s.bytes().map(u32::from).collect());
        let prompt = |questions: usize| Prompt {
            state: "s".repeat(4000),
            goal: "g".to_owned(),
            questions: vec!["q".repeat(100); questions],
        };
        // 4,000 state bytes plus the wrapper, and 109 ids per question.
        assert!(prompt(38).tokens(encode).is_ok());
        assert_eq!(
            prompt(40).tokens(encode).unwrap_err(),
            DeciderError::Bounds("prompt tokens")
        );
    }

    #[test]
    fn goals_past_500_bytes_are_refused() {
        let packet = Packet::build(Language::Rust, "Billing::charge", METHOD).unwrap();
        assert!(
            packet
                .request(&"g".repeat(MAX_GOAL_BYTES), packet.syntax_fallback())
                .is_ok()
        );
        assert_eq!(
            packet
                .request(&"g".repeat(MAX_GOAL_BYTES + 1), packet.syntax_fallback())
                .unwrap_err(),
            DeciderError::Bounds("goal bytes")
        );
    }

    #[test]
    fn packets_refuse_input_beyond_the_selected_method() {
        assert_eq!(
            Packet::build(
                Language::Rust,
                "first",
                "fn first() { a(); } fn second() { b(); }"
            )
            .unwrap_err(),
            DeciderError::Index("input is more than one method")
        );
    }

    #[test]
    fn tsx_methods_build_packets_labelled_typescript() {
        let method = "function render() {\n  return <div />;\n}";
        assert!(Packet::build(Language::TypeScript, "render", method).is_err());
        let packet = Packet::build(Language::Tsx, "render", method).unwrap();
        let request = packet.request("goal", packet.syntax_facts()).unwrap();
        assert!(request.state().starts_with("Language typescript\n"));
    }

    #[test]
    fn requests_refuse_invalid_goals_and_facts() {
        let packet = Packet::build(Language::Rust, "Billing::charge", METHOD).unwrap();
        assert!(packet.request("  \n", packet.syntax_fallback()).is_err());
        let mut facts = packet.syntax_fallback();
        facts[1].controls = vec![1];
        assert_eq!(
            packet.request("goal", facts).unwrap_err(),
            DeciderError::Request("block references must be unique earlier blocks")
        );
        let mut facts = packet.syntax_fallback();
        facts[0].targets = vec!["bad\u{200b}name".to_owned()];
        assert!(packet.request("goal", facts).is_err());
        let mut facts = packet.syntax_fallback();
        facts[0].unresolved = 1025;
        assert!(packet.request("goal", facts).is_err());
        assert!(packet.request("goal", Vec::new()).is_err());
    }

    #[test]
    fn methods_are_bounded_before_parsing() {
        let long = format!(
            "fn f() {{\n{}}}",
            "    let a = 1;\n".repeat(MAX_METHOD_LINES)
        );
        assert_eq!(
            Packet::build(Language::Rust, "f", &long).unwrap_err(),
            DeciderError::Bounds("method lines")
        );
        let wide = format!("fn f() {{ let a = \"{}\"; }}", "x".repeat(MAX_METHOD_BYTES));
        assert_eq!(
            Packet::build(Language::Rust, "f", &wide).unwrap_err(),
            DeciderError::Bounds("method bytes")
        );
        assert!(Language::from_name(".RS") == Some(Language::Rust));
        assert_eq!(Language::from_name("tsx"), Some(Language::Tsx));
        assert_eq!(Language::TypeScript.for_path("ui/App.tsx"), Language::Tsx);
        assert_eq!(
            Language::TypeScript.for_path("ui/app.ts"),
            Language::TypeScript
        );
        assert_eq!(
            Language::JavaScript.for_path("ui/App.tsx"),
            Language::JavaScript
        );
    }

    #[test]
    fn every_language_segments_a_small_method() {
        let cases = [
            (
                Language::Java,
                "void run() {\n  if (ok) {\n    go();\n  }\n}",
                2,
            ),
            (
                Language::TypeScript,
                "run(): void {\n  for (const x of xs) {\n    go(x);\n  }\n}",
                2,
            ),
            (
                Language::JavaScript,
                "function run() {\n  try {\n    go();\n  } catch (e) {\n    log(e);\n  }\n}",
                4,
            ),
            (
                Language::Python,
                "def run(self):\n    \"\"\"Docs.\"\"\"\n    with lock:\n        go()\n",
                3,
            ),
            (
                Language::Go,
                "func run() error {\n\tif err := work(); err != nil {\n\t\treturn err\n\t}\n\treturn nil\n}",
                3,
            ),
        ];
        for (language, method, count) in cases {
            let packet = Packet::build(language, "run", method)
                .unwrap_or_else(|e| panic!("{language:?}: {e}"));
            assert_eq!(packet.blocks().len(), count, "{language:?}");
            packet
                .request("goal", packet.syntax_facts())
                .unwrap()
                .to_json();
        }
    }
}
