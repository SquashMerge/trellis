# Design: the Strands diagram decider for Sequence and an agent method digest

**Status: proposed design, revised to the owner's answers of 2026-12-16 and to the slice 0
data that arrived the same day. No product code is in this change.** The contract text it
needs is listed under [Contract amendments](#contract-amendments); each amendment lands as
its own file with the slice that needs it.

## The owner's rulings (2026-12-16)

1. Trellis uses a locally run, user-supplied model, the **Strands diagram decider 1.0**, for:
   - goal-based step filtering in Sequence, at three levels (overview, standard, detailed);
   - a compressed "what matters in this method" digest that agents read over MCP.
2. **The local model replaces the hosted Jev path.** There is no hosted option. The
   2026-12-09 plan to use Jev for this filter is withdrawn.
3. Investigate running the model **in-process from Rust**, as Trellis runs voyage-4-nano for
   semantic search, instead of a Python worker. If that is feasible, make it the plan, and
   keep the bundle's Python worker only as a parity oracle or a fallback.

This note's answer to ruling 3: **the Rust path is feasible.** [The Rust runtime](#the-rust-runtime)
says why and what it costs.

### The owner's answers to this note's questions (2026-12-16)

The owner accepted the supervisor's recommendations on the nine questions of the first
draft:

1. **Runtime.** In-process Rust (Candle) is the plan. The bundle's Python worker is a
   development-time parity oracle only, never a product fallback.
2. **Facts.** For slice 0, ask the bundle's author for both the training-time fact
   extractor and its outputs on the benchmark.
3. **Sequence ship bar.** The Sequence filter ships at **at least 85% accuracy** with
   Trellis-built facts on the benchmark.
4. **Digest goal.** The agent supplies the goal. A generic default goal ships only if it
   measures at or above the model-free baseline digest. The model-free baseline digest
   ships regardless.
5. **CPU-only hosts.** The browser Sequence filter only. The model digest over MCP is
   offered only where Metal is available and it fits the 5 s call deadline.
6. **Method text convention.** A question for the bundle's author, for slice 0. It is now
   answered: see [Method text and candidates](#method-text-and-candidates).
7. **Memory.** Aim for Q8_0 (about 2 GB) if it passes the same parity gate, with bf16 as the
   fallback form, and unload after 10 minutes idle.
8. **Licence.** The Apache 2.0 statement at the pinned base revision is a sufficient
   record.
9. **Expanded callee bodies.** Later; out of scope for now.

### Slice 0 is delivered (2026-12-16)

The bundle's author delivered a private parity packet. It names private code, so it stays in
the private evidence archive outside Git, and this note quotes only aggregates. It holds:

- **The benchmark:** all 94 goals and 1,379 decisions over 46 distinct methods (664
  candidate occurrences), as the exact requests `ordinal.py` takes, with the gold labels,
  separate per-level judgments and the recorded MLX outputs.
- **Intermediate tensors** for every decision: token IDs, the per-block hidden states, the
  readout logits, the head features and the level logits.
- **The trained heads**, the tokenizer, the conversion routine and tensor inventories.
- **The training-time fact extractor** (owner answer 2): its source, its raw events per
  method and its projected facts on the benchmark.
- **Parity tools:** a request rebuilder, a head replay from hidden states, and a comparator
  with a `--gate T` mode.

A fresh MLX run on the extracted packet reproduced every saved probability, level mass,
minimum level and selection under both presets. Replaying the saved hidden states through
the heads alone also reproduced every probability exactly. **Q8_0 is untested.** The
original BF16 weights (about 9.5 GB, multimodal) exist on the source machine and are not
copied.

## What the bundle is

The bundle is a relocatable directory, `strands-diagram-decider-v1/` (4.6 GB), with a
`SHA256SUMS` over every file and a `RELEASE.json` that names its head and backbone hashes.
It is offline and has no network code.

- **Backbone.** `checkpoint/model.safetensors` is a fine-tuned Gemma 4 E2B text decoder
  (`google/gemma-4-E2B-it`, base revision `3e22461f`), MLX affine 8-bit with group size 64.
  It holds the language model only: 1,096 tensors and 4.63 B parameters, of which about
  2.35 B are the per-layer embedding table, 0.40 B the token embedding table and about
  1.9 B the 35 decoder layers. Its file is 4.9 GB.
- **Heads.**
  - A bf16 readout (`original_net/readout.safetensors`), of which two codes (false, true)
    are read.
  - A logistic context head with hand-built features (`original_net/context.json`, 88
    coefficients). Its residual anchor path is inactive in this checkpoint.
  - A 23-epoch ordinal head (`ordinal.npz`): three small tanh MLPs over 137 features (the
    88 plus 49 detail features), averaged, which turn one block's evidence into three
    nested cumulative probabilities.
- **Runtime.** `ordinal.py` and about 2,000 lines of Python under `runtime/`. Two backends
  ship: MLX on Apple Silicon (the measured one) and a portable PyTorch backend
  (`runtime/torch_backend.py`) that reimplements the whole Gemma 4 forward pass in about
  170 lines without `transformers`.
- **Licences.** The bundle's code and checkpoint are labelled Apache 2.0, MLX-LM is MIT,
  and the base model card for `google/gemma-4-E2B-it` states Apache 2.0 (checked
  2026-12-16). Trellis never distributes, downloads or converts-and-ships the weights; see
  [Licensing](#licensing).

### Its contract

One request is one method, one goal and every candidate block of that method:

- **The method.** The language (`rust`, `java`, `typescript`, `javascript`, `python`, `go`),
  the symbol name and the whole method text, line 1 first.
- **The candidate blocks.** Statement-level blocks in source order, each with one-based
  inclusive lines and an optional parent. They are **not** free-form: the worker re-parses
  the method with tree-sitter (`runtime/diagram_syntax.py`) and rejects a block list that
  does not match its own extraction exactly (`N parsed vs M supplied blocks`).
- **Seven facts per block:** `depends_on`, `controls`, `predecessors`, `targets`,
  `unresolved`, `effects` and `exits`. The worker derives the rest of the v2 evidence
  packet (syntax kind, role, header, branches and error flags) from its own parse.
- **One goal**, unprefixed, for example "Show how a payment is captured and posted to the
  ledger."

The reply has, for each block, `p_keep` at the three levels (nested:
overview ≤ standard ≤ detailed), `minimum_level` (or `never`) and the keep lists per level.
Changing the threshold (default 0.5, concise 0.5222…) re-reads the same probabilities and
needs no new inference. A different goal needs a new forward pass.

The prompt carries the goal, so **the goal is inside the model's input, not a filter over
its output**: one forward pass scores all blocks for one goal. The evidence packet is
goal-independent and can be reused across goals for the same method state.

### Measured behaviour

From the bundle's `PORTABILITY.json` (M2 Max, MLX, resident worker, precomputed evidence;
model load, IPC and indexing excluded):

| 1,379 decisions, 94 goals | Accuracy | Precision | Recall | Omitted | Whole-goal p95 |
|---|---:|---:|---:|---:|---:|
| Default (0.5) | 88.0% | 88.6% | 86.1% | 53.4% | 466 ms |
| Concise (0.522) | 87.7% | 89.3% | 84.6% | 54.6% | 428 ms |

Mean 14.7 candidates per goal, about 6.8 kept. The score compares each block's
**standard** probability with its gold label; the separate per-level judgments differ from
gold on 134 blocks and measure a different task. **The sample is mostly Rust**: on the
939-decision test split, 48 of 62 goals are Rust, 6 Java, 4 Python and 4 TypeScript; the
extra split adds 16 JavaScript and 16 Go goals. Per-language accuracy (86–92%) rests on as
few as four goals for Python and TypeScript, so it is not evidence of per-language quality.
Near the cutoffs, one standard probability is within 0.001 of 0.5 and four are within
0.001 of the concise cutoff, so a tiny numeric drift can flip a discrete answer there.

## How Sequence works today

The Sequence view ([contract](../sequence-slice-contract.md)) is a static possible-path view
built per language by the behaviour adapters (`src/behavior_{rust,java,js,python}.rs`) from
the cached source and the measured native calls, then enriched from the selected semantic
producer (`src/sequence_read.rs`, `src/call_selection.rs`). Its unit is the
`SequenceStep` (`src/behavior.rs`): calls, branches, loops, `try`, returns, throws, awaits,
boundaries, notes and effects, nested through `children`, `alternate` and `folded`, each with
a source range.

What decides visibility today is deterministic: incidental external, logging and accessor
calls are hidden (#536, #543), Interactions draws only cross-column arrows (#636), and
callbacks are shown only when they hold an interaction or a hop (#888). Nothing is
goal-based. The original slice contract says a plain method click never calls a model
("Pure method click never calls questions/ACP/Jev"); the retired selection experiment
(`docs/research/selection/`) left no runtime behind.

**Where a filter plugs in.** After the view is built and enriched, and before the visible
bound (`cap_visible`) runs, the way incidental hiding plugs in. A goal filter marks steps of
the seed's own body hidden. The decider's blocks and Sequence's steps are different units, so
the filter maps them by lines: each step belongs to the innermost candidate block whose lines
contain the step's start line.

## Method text and candidates

The bundle's author answered the method text question (owner answer 6), and the packet's
source audit confirms it on all 46 benchmark methods.

- **The text is the declaration node's span.** Take the UTF-8 byte slice from the
  declaration node's start byte to its exclusive end byte in the file:
  - it starts at the node's first token, with no leading indentation;
  - interior lines keep their original indentation, blank lines, comments and docstrings;
  - the text is **not** dedented;
  - lines are joined with LF, with no enclosing class or `impl` and no trailing file
    newline.

  For an indented method, line 1 starts at column zero and later lines keep their
  indentation. On the benchmark, 14 methods started at column zero, 8 at column two and 24
  at column four.
- **What is in and out of the span.**
  - Adjacent doc comments outside the node are skipped.
  - Rust outer attributes and doc comments are siblings of the function, so they stay out.
  - Java annotations inside the declaration node stay in.
  - For Python, the text is the inner `def` (or `async def`), without the decorator
    wrapper.
  - A TypeScript method's sibling decorators stay out.
  - The rule is the node span, including any modifier actually inside it.
- **Parsing.** The method text is parsed alone, with the reference's temporary wrappers:
  - a class wrapper for Java;
  - standalone first, then a class or assignment context, for JavaScript and TypeScript;
  - Rust and Python as given.

  The wrappers never enter the state text.
- **Candidates.** Segmentation follows the reference rule, `diagram_syntax.extract` in the
  bundle's runtime, which is verified on all 94 goals:
  1. walk the body's named children in source order, flattening block containers;
  2. skip comments, attributes and empty statements;
  3. emit each node's header, from its start to its first nested region;
  4. number the blocks `B01`, `B02` and so on in traversal order.

  A candidate is a statement or header, not a call: one statement with three calls is one
  candidate, and a branch header, assignment, return or docstring can be one. Trellis ports
  this rule exactly on the same grammar versions. A segmentation difference is reported as
  candidate coverage, separately from accuracy, because comparing unrelated `B01` entries
  hides it.

## Which facts Trellis can supply

Go is in the decider's language set but Trellis does not index Go, so the five languages are
Rust, Java, TypeScript, JavaScript and Python.

**The training facts came from compilers.** The benchmark's facts were projected from
per-language compiler frontends:
- rust-analyzer;
- `javac` trees and attribution;
- the TypeScript compiler API (for TypeScript and JavaScript);
- CPython bytecode with Jedi;
- `go/types` with a CFG builder.

Replay mapped 595 of 597 call sites to blocks and resolved 497 of the mapped sites. Trellis
has no such frontends per method. The ablation below shows it doesn't need them.

| Input | Trellis source | Rust | Java | TS | JS | Python | When and how |
|---|---|---|---|---|---|---|---|
| Candidate blocks and syntax metadata | Port of the bundle's `extract` on the same grammars | yes | yes | yes | yes | yes | **Slice 1.** Port `diagram_syntax.py` (150 lines). Trellis pins the **same grammar versions** (tree-sitter 0.27, rust 0.24, java 0.23, python 0.25, typescript 0.23, javascript 0.25). |
| `depends_on` | Port of the bundle's own syntactic def-use (`method_evidence._symbols`, `_link`) | partial | partial | partial | partial | partial | **Slice 1.** Port it. It is the ablation's syntax-derived arm, and what the bundle itself computes when no packet is given. Syntactic only: no aliasing, dotted paths only. |
| `controls` | Ancestor blocks that are control headers | yes | yes | yes | yes | yes | **Slice 1.** Derived from the block tree. |
| `predecessors` | Jump and early-exit edges | partial | partial | partial | partial | partial | **Slice 1, optional.** Start with `after_exit` (which the bundle already computes into `branches`) plus `break`/`continue` to their loop. No CFG in Trellis. |
| `targets` | Fresh exact semantic bindings of the block's measured calls (`call_disposition`) | with rust-analyzer | with scip-java | with scip-typescript | with scip-typescript | with Pyrefly | **Enrichment, later.** Already computed for Sequence enrichment. Name a target by its declaration's stable key, or an external SCIP symbol's descriptor. Without a published producer: none. Name-matched calls (Decision 0012) are never targets. |
| `unresolved` | Measured native calls in the block minus resolved ones | yes | yes | yes | yes | yes | **Slice 1.** Count from the native call sites. Without a producer every call is unresolved. |
| `effects` | Syntax plus resolved targets | partial | partial | partial | partial | partial | **Enrichment, later** (syntax-only parts may come earlier). `diagnostic`: the #543 logging rule. `local`, `receiver`, `state`: the def-use port's writes (declared local, `self.`/`this.`, other). `scheduled`: a #888 callback or a spawn/submit/timer call. `io`: a resolved external target in a small reviewed package list. `mutation`: any non-local write. |
| `exits` | Syntax | yes | yes | yes | yes | yes | **Slice 1.** `return`, `throw`/`raise`, `break`, `continue`, `yield`, `await` and Rust `?`, as the adapters already recognise. |

### How much the facts matter

The bundle's author reran all 94 goals under each condition, with the same MLX model and
frozen heads, a fresh forward pass per case and no fitting on these labels. Accuracy is the
standard probability at the 0.5 cutoff against the 1,379 gold labels:

| Supplied evidence | Accuracy | Brier | Goal ranking | Answers gained / lost |
|---|---:|---:|---:|---:|
| Full compiler evidence | 88.03% | 0.0901 | 96.4% | 0 / 0 |
| Empty `targets` | 88.03% | 0.0899 | 96.4% | 5 / 5 |
| Empty `effects` | 87.82% | 0.0905 | 96.0% | 5 / 8 |
| Empty `depends_on` | 87.96% | 0.0907 | 95.0% | 24 / 25 |
| Syntax-derived `depends_on` only, every other field empty | 87.74% | 0.0912 | 96.0% | 17 / 21 |
| All seven fields empty | 87.16% | 0.0926 | 95.0% | 27 / 39 |

Two conclusions:

- **A syntax-only fact builder clears the owner's 85% bar with margin.** The
  syntax-derived arm keeps only the bundle's own syntactic def/use estimate, with `controls`
  and `predecessors` empty, no targets or effects, `unresolved` zero and `exits` false. It
  still scores 87.74%. Trellis's syntax builder supplies more than that arm: structural
  `controls`, syntactic `exits` and native `unresolved` counts. More fields can move answers
  either way, so the Trellis arm is measured, not assumed.
- **Semantic producers become optional enrichment.** Emptying `targets` costs nothing in
  aggregate and emptying `effects` 0.2 point. Slice 1 is therefore planned around syntax
  facts, with targets and effects from semantic producers as later enrichment.

The author's caution holds: an equal score can hide changed answers. Emptying `targets`
changed ten answers at identical accuracy, and emptying `depends_on` changed 49 and lowered
ranking. So the Trellis measurement reports **which blocks changed**, and ranking, Brier and
recall, not only the score. If ranking holds but probability calibration moves, a monotone
recalibration is fitted on disjoint Trellis dev methods, keeping the three levels ordered,
and precision and recall are rechecked at both cutoffs. The 94 benchmark goals are kept for
parity and are never used to fit. A claim of improvement needs a fresh repository holdout.

## The Rust runtime

### How voyage-4-nano runs today

Semantic search ([semantic-search-candle.md](../semantic-search-candle.md),
[local-topology T02](../local-topology.md)) runs voyage-4-nano in-process with Candle
`candle-core`/`candle-nn` **0.11.1** and `tokenizers` 0.23.2. The model code is a private
inference-only port (`src/search_embed/qwen3.rs`); Trellis never runs the upstream Python.

- **Weights.** A user-supplied or explicitly installed snapshot in `<data>/models/…`,
  verified against reviewed SHA-256 pins before loading. No bundled weights, no automatic
  download. `~/.config/trellis/config.toml` and `TRELLIS_SEARCH_MODEL` select it.
- **Backend.** `auto`, `cpu` or `metal`; Metal needs `--features metal`; an explicit Metal
  request that cannot be honoured is a typed error, never a silent CPU fallback.
- **Lifetime.** One daemon-wide owner (`src/daemon/search.rs`) loads the model lazily, runs
  one job at a time and unloads it after 600 s idle.
- **Parity.** A real-model utility (`--example semantic_search_parity`) and an ignored
  external-weight test compare against saved Python vectors on CPU and Metal under an
  owner-ratified rule (every card cosine ≥ 0.999, no recall or MRR regression). CI runs only
  tiny-architecture and postprocessing tests.

### Can the decider run the same way?

Yes. Nothing in it needs Python at inference time.

- **The architecture is fully specified by a small reference.** `torch_backend.py` is a
  complete, self-contained Gemma 4 E2B forward pass in about 170 lines:
  - per-layer input embeddings (PLE), projected and mixed;
  - 15 "owner" layers that compute K/V and 20 KV-shared layers that reuse the last owner
    layer's K/V per attention kind;
  - sliding and full attention, with head dims 256 and 512, one KV head, Q/K/V RMS norms
    and attention scale 1.0;
  - default RoPE on sliding layers and proportional, partial (0.25) RoPE on full layers;
  - a GELU-tanh MLP, double width on the shared layers, `layer_scalar` and the
    per-layer-input gate.

  Every operation is a Candle primitive: linear, RMS norm, GELU-tanh, softmax, matmul,
  gather and concatenation. Trellis ports it as `qwen3.rs` was ported, as a private module.
  Candle's `candle-transformers` has no Gemma 4, and Trellis doesn't depend on that crate
  anyway.
- **The packed forward pass is part of the port.** The method's tokens (the "state") attend
  bidirectionally among themselves only. Each block's question tokens attend to the state and
  to their own tokens. Past the last owner layer, only each question's final token is
  carried. So the 20 shared layers run on about 15 rows, not on thousands of tokens. Neither
  reference applies Gemma's 512-token sliding window, and the port follows the references,
  not upstream Gemma.
- **The weights load directly.** MLX affine 8-bit is a documented layout: four u8 codes per
  little-endian u32, with bf16 `scales` and `biases` per 64 values, `w = bias + scale·code`.
  The PyTorch reference dequantizes exactly this way, in f32, and rounds to bf16.
  - **Embedding tables.** These stay quantized in the memory-mapped safetensors file, and
    only the rows a request's tokens use are dequantized, as the reference does. Trellis
    already gathers rows this way for voyage's bf16 token table (#1247).
  - **Layers.** There are two forms, both converted at load, so nothing converted is ever
    written or distributed. By owner answer 7, Q8_0 is the aim and bf16 the fallback:
    - **Q8_0 (the target form).** Requantize the decoder-layer matrices to GGML Q8_0
      (32-value blocks, symmetric) for Candle's `QMatMul` on CPU and Metal. About 2.0 GB
      resident for the layers. The embedding tables stay in the file's MLX 8-bit form,
      memory-mapped and gathered per token; converting them too would bring all matrices
      to about 4.9 GB. Q8_0 is lossy relative to the MLX codes and **untested**, so it
      ships only if it passes the same parity gate. There is no GGML type for affine 8-bit
      with group 64, so the exact MLX quantization can't be kept without a custom kernel. A
      custom Candle op for MLX affine matmul is possible, but is not proposed unless both
      forms fail.
    - **The Q8_0 source.** The bundle's author advises converting Q8_0 directly from the
      original BF16 weights, to avoid a second lossy conversion. Users have only the MLX
      bundle, so the product path requantizes from the MLX codes. Slice 2 measures that
      path. If the BF16 original is copied over, slice 2 also measures a BF16-sourced Q8_0
      as a diagnostic, to separate double-quantization loss from Q8_0 loss. If only the
      BF16-sourced form passed, whether users must also supply the 9.5 GB BF16 file would
      be an owner decision.
    - **bf16 (the fallback form, built first).** Dequantize to bf16 exactly as the PyTorch
      reference does, which gives byte-identical weights to that reference. About 3.8 GB
      resident. It is built first because it separates port errors from quantization
      error, and it is the shipped form if Q8_0 fails the gate.
- **The tokenizer** is a standard `tokenizer.json` (Gemma 4, 262,144 tokens). Trellis already
  uses `tokenizers` 0.23.2; the bundle used 0.23.3. Prompt rendering (`core/prompt.py`) is
  plain string assembly with four control tokens, and the bundle checks their IDs at load;
  the port does the same.
- **The heads and features are plain arithmetic** over the hidden states and the packet,
  in NumPy f64 (`brief.py`, `context_head.py`, `flow.py`, `relevance.py`,
  `graph_features.py`, `syntax_features.py`, `compiler_layer.py`, `ordered_head.py`,
  `core/readout.py`). Porting needs care, not research:
  - a few regular expressions use lookaround, which the `regex` crate lacks, so they become
    small hand-written matchers;
  - Python's `str.split()`, `isprintable` and `lower()` semantics must be matched;
  - `ordinal.npz` needs an `.npy` reader;
  - the readout's bf16 rounding (`round_to_bf16`) and the 4-decimal rounding of the base
    probability are part of the arithmetic and are ported exactly.

**What does not port for free.** Latency and numerics:

- **Latency.** Candle's Metal kernels are generally slower than MLX's. The estimate below
  is an estimate, to be measured in slice 2.
- **Numerics.** The two shipped references already disagree. The bundle's own self-test
  holds MLX to 1e-7 against its saved values but accepts **±0.05** in probability for the
  PyTorch path, and prints "known control differences" where a decision flips. A Rust port
  is in the PyTorch position. The gate below is therefore on decisions and accuracy, not on
  bits.

### Expected cost

Work per goal is dominated by the 15 owner layers over all tokens, at about 36 M weights per
layer, or 1.1 GFLOP per token. A typical request is about 2,000 tokens (a method of
600–1,200 tokens plus about 15 questions of 60–80 tokens), so it is about 2.2 TFLOP. The
shared layers add about 40 GFLOP.

| Host | Form | Estimate per goal | Basis |
|---|---|---|---|
| M2 Max, MLX (bundle) | MLX 8-bit | 0.3–0.47 s p95 | measured |
| M2 Max, Candle Metal | Q8_0 or bf16 | about 0.5–1.5 s | Candle Metal at 1–3× MLX; to be measured |
| Linux or macOS CPU, Candle | Q8_0 or bf16 | about 2–8 s | 0.3–1 TFLOP/s effective; to be measured |

Memory for Q8_0 is about 2.0 GB of layer weights (bf16: about 3.8 GB), plus activations and
the page cache of the embedding rows touched. With the input bounds below, attention needs
about 0.5 GB at worst, using query-chunked attention.

**Linux and other CPU-only hosts.** CPU works. CUDA is not a Trellis build target, so Linux
is CPU-only. By owner answer 5, a CPU-only host gets the browser Sequence filter, behind a
progress state, and not the model digest over MCP.

### Parity gate

This follows the owner-ratified voyage rule in shape: per-item bounds plus no regression in
aggregate. It is a proposal for ratification. It is run on CPU and on Metal, recorded
separately, for each weight form: bf16 first, then Q8_0, which ships only if it passes.

The slice 0 packet makes the gate **staged**. Each stage feeds the Rust code the
reference's own inputs for that stage, so a failure names the stage that drifted. The
packet's head replay and comparator (`compare.py`, with `--gate T` and `--all`) run the
Python side.

| Stage | Rust input | Compared with | Bound |
|---|---|---|---|
| 1. Packet | The benchmark's method text and facts | The reference requests: state text, block index, questions and v2 evidence | Byte-identical |
| 2. Token IDs | The reference requests | The saved token IDs: shared state, `method_tokens` boundary and each question's suffix | Identical |
| 3. Hidden states | The reference token IDs | The saved 1,379 × 1,536 normalized hidden rows | Per-row cosine ≥ 0.999 and maximum absolute error recorded. Then the Rust rows go through the Python head replay, and `compare.py --all` reports the drift they cause. |
| 4. Readout logits | The saved hidden rows | The saved two-code logits (after bf16 rounding, before softcap) | Identical, or one bf16 step where a sum falls on a rounding boundary, as the reference documents |
| 5. Head features | The saved hidden rows and rounded probabilities | The saved 137 features per block | Within 1e-9 |
| 6. Level logits | The saved features | The saved three ordered logits per block | Within 1e-9. The probabilities then pass `compare.py --gate 0`: the head port alone is exact. |
| 7. End to end | The reference requests | The recorded MLX outputs | See below |

Stage 7 is the full model with the reference's own packets, judged against MLX:
- `compare.py --gate 0.05` passes: every probability is within 0.05 of MLX at all three
  levels, the bundle's own portable tolerance.
  - That command also fails on any changed minimum level. Five standard probabilities lie
    within 0.001 of a cutoff, so a correct port can flip one there.
  - A changed minimum level is therefore accepted only where the MLX probability lies
    within the run's measured maximum error of the cutoff. `--all` lists each one.
- The decision agrees with MLX on at least 99% of the 1,379 decisions at each level.
- Accuracy on the gold labels is no more than 0.5 point below MLX's 88.03% (default) and
  87.74% (concise).

Two more checks:
- **Stability.** Two runs of the same binary, bundle and backend give identical
  probabilities.
- **Unit of comparison.** One goal is always scored with all its candidates. Splitting a
  goal changes the head's goal-wide mean and other cross-block features.

The packet stays in the private evidence archive outside Git, because some benchmark
methods are private code, as the voyage reference corpus does. The Rust exporters (token
IDs, hidden rows in the packet's layout, and responses in the comparator's format) are
committed; the data is not.

### Accuracy with Trellis's facts

The parity gate proves the port. A separate measurement says what users get. It changes one
thing at a time, as the packet's guide advises: first the facts, with the method text and
block IDs frozen, then Trellis's own segmentation.

- **A.** The reference packets: 88.03%, the gate's run.
- **B.** Trellis's syntax-only facts (slice 1) substituted into the reference requests:
  syntactic `depends_on`, `controls`, `exits` and native `unresolved` counts. The ship bar
  applies to this arm.
- **C.** B plus semantic enrichment where a producer is published: `targets` and
  `effects`. This is later work, kept only if it helps.
- **D.** B with Trellis's own text extraction and segmentation, end to end from the
  indexed checkout. Candidate coverage and aligned-block metrics are reported separately.

Each arm reports:
- accuracy, Brier, goal ranking, precision, recall and compression;
- the blocks whose answers changed relative to A;
- results per language.

This needs the benchmark methods indexed by Trellis: the public ones are cloned at their
revisions, and the private ones stay local.

**Ship bar (owner answer 3).** The Sequence filter ships when arm B, and arm D, reach **at
least 85% accuracy** on the benchmark with the shipped weight form. The syntax-derived
ablation at 87.74% says this is expected. The training-time extractor's outputs show which
fact a changed block comes from. If ranking holds but calibration moves, the monotone
recalibration described [above](#how-much-the-facts-matter) is fitted on disjoint dev
methods, never on the benchmark.

### The Python worker's role

**Parity oracle only (owner answer 1).** A development tool runs the bundle's `ordinal.py` in
the bundle's own Python 3.12 environment to produce reference outputs for fixtures and for
the gate. The daemon never launches it, CI never needs it, and it is never a product
fallback. If the Rust port fails its gate, the port is fixed.

## Proposed design

### Configuration and the bundle

```toml
# ~/.config/trellis/config.toml
[decider]
bundle = "/absolute/path/strands-diagram-decider-v1"   # no default; absent = off
backend = "auto"                                       # auto | cpu | metal
weights = "q8_0"                                       # q8_0 | bf16; q8_0 only once it passes the gate
```

`TRELLIS_DECIDER_BUNDLE` and `TRELLIS_DECIDER_BACKEND` are development overrides, as for
search. Configuration is daemon-wide and read at startup. The bundle is used in place:

- Trellis never copies, downloads, installs or converts it to disk.
- Trellis never executes any file in it.

**Pin.** Trellis pins one release: `RELEASE.json` version `1.0.0`, `head_sha256`
`cf085e86…`, `backbone_sha256` `5d07a526…`, and the digests of the files it reads:

- `checkpoint/model.safetensors` and `checkpoint/config.json`;
- `tokenizer.json` and `tokenizer_config.json`;
- `decision.json` and `decision_config.json`;
- `calibration.json` and the `original_net`, `control` and `fallback` readouts and contexts;
- `ordinal.npz`.

A missing file, a different release or a digest mismatch makes the decider unavailable, with
a typed reason. Hashing the 4.9 GB file takes seconds, so it is done once when the model is
loaded, not per request.

**`trellis decider check`** is a CLI that talks to no daemon:
1. It verifies the pin.
2. It loads the model on the selected backend.
3. It scores the bundle's synthetic `ordinal-smoke.json` goals.
4. It compares them with their saved values, under gate 2's per-block bound.
5. It reports the backend, the weight form, the load time, the peak resident memory and the
   per-goal latency.

`trellis decider status` asks the daemon whether the model is loaded, its idle deadline and
the last failure.

**Typed unavailability.** Every consumer gets one closed reason:
- `not_configured`;
- `bundle_missing`;
- `bundle_unsupported` (release or digest);
- `backend_unavailable`;
- `load_failed` (including allocation failure);
- `loading`;
- `busy`;
- `unsupported_language`;
- `method_unsupported` (parse or bounds);
- `not_offered` (the model digest on a host without Metal, owner answer 5);
- `failed` (runtime error).

None of these is a partial result: Sequence shows the unfiltered view, and the digest falls
back to the model-free baseline digest.

### One resident model per daemon

The decider lives in a `DeciderService` owned by the per-user daemon, beside the search
service. That makes it one model per host, because there is one daemon per user.

- **Load.** Lazy, on the first goal request; never at daemon start.
- **Unload.** 600 s (10 minutes) after the last request, as for search, or on
  `daemon stop` (owner answer 7). Both models may be resident at once. On a
  memory-constrained host the user keeps the decider off by not configuring it.
- **One job at a time.** The service owns the model and runs requests FIFO from a bounded
  queue of 8. A full queue answers `busy`. A request names one method and one goal, and
  inference for different goals is never batched across requests.
- **Deadlines.** A request carries its caller's deadline: the browser's request bound, or
  MCP's 5 s call deadline. A request that cannot start before its deadline fails `busy` or
  `loading` without running. A started inference runs to completion, which is bounded by
  the input bounds, and fills the cache. Its caller still gets the deadline failure if it
  ran past it, and inference is never detached to make a timeout look complete.
- **Input bounds.** These are new, and checked before tokenizing:
  - the method is at most 400 lines and 32 KiB;
  - at most 96 candidate blocks;
  - at most 8,192 tokens for the state plus all questions.

  The model's own validated limit is 32,768 tokens. These bounds keep attention memory and
  latency predictable. A larger method is `method_unsupported`.
- **Coordination.** The service is one owner with a signal per request, which follows
  `CLAUDE.md`'s owner-and-signal rule. It holds no registry or index lock while inferring.
  The packet is built from one admitted snapshot before the job is queued, so inference
  never reads the index.

### Caching

- **Packet cache.** The goal-independent packet: the state text, the blocks and the
  facts. It is keyed by the method's identity:
  - the document content hash and the declaration range;
  - the language;
  - the selected producer and its binding basis, since `targets` change when the
    producer's evidence does;
  - the packet-builder version.
- **Answer cache.** The full reply for all three levels. It is keyed by the packet key, the
  goal text's exact bytes, the pinned bundle identity and the runtime form (backend and
  weights, because probabilities differ slightly between them).

Both are in-memory LRUs in the service. The packet cache holds 512 packets and the answer
cache 1,024 answers. Both are disposable and never persisted, matching "trust what Trellis
wrote" without a new store. Switching level or threshold needs no lookup at all, because the
reply already holds every level's probabilities.

**A later optimisation.** Method tokens never attend to goal tokens, so their owner-layer
K/V is goal-independent and could be cached across goals for the same method. This is not
proposed for the first slices.

### Sequence: a goal filter

- **Request.** `POST /api/sequence` gains an optional
  `goal: {text: string (1–500 bytes), mode?: "default"|"concise"}`. Without it, nothing
  changes and no model runs, so a plain method click still never runs one.
- **Filter.** With it, the server builds the seed's packet from the same snapshot, scores
  it, and annotates each of the seed's own steps with `goalLevel`: the `minimum_level` of
  its block, or `never`. A step stays drawable at a level when its block is kept at that
  level, or when a block nested inside it is kept, so a kept call keeps its enclosing
  `alt`/`loop` frame. HTTP hops (#853) and folded early exits (#542) are never hidden by
  the goal.
- **Levels in the browser.** The browser switches Overview, Standard, Detailed and All
  without another request.
- **Response.** The response gains
  `goal: {state, reason?, mode, threshold, blocks, kept: {overview, standard, detailed}}`.
  Every other DTO field keeps its meaning.
- **Bounds.** Goal-hidden steps don't count toward the visible bound, as incidental steps
  don't (#536). The status line says "N steps outside the goal hidden (model filter, not
  proof)".
- **Unavailable.** When the decider is unavailable, the view is the unfiltered view with
  `goal.state: "unavailable"` and the reason.
- **Scope.** The filter applies to the seed's own body only. Expanded callee bodies keep
  today's rules. Filtering them would need one inference per body; by owner answer 9 that
  is later work, out of scope here.
- **CPU-only hosts.** The filter is offered there too (owner answer 5), behind a progress
  state, because a goal can take seconds.
- **Interactions and Pele.** Both are unchanged: the filter only hides steps, and the
  renderer draws what is shown.

### Agents: a method digest

`trellis_read_source` is no longer in the default catalog (#1597). Agents read method bodies
through `trellis_declaration` with `includeBody` (#1597) or Explore's `source` aspect
(#1584). The digest belongs **there**, as a form of the body, not as a new tool:

There are two digests (owner answer 4):

- **The baseline digest** is model-free and deterministic. It keeps the signature, calls,
  control headers and exits, and drops plain local bindings and logging. It is built from
  slice 1's block extraction, so it needs no bundle. It ships regardless, on every host.
- **The model digest** is goal-driven. The agent supplies the goal, ideally its own
  question ("how is a refund posted to the ledger?"), which is in distribution: the model
  was trained on goal-specific diagram questions. It is offered only where Metal is
  available and it fits the 5 s call deadline (owner answer 5).

The wire:

- **Input.** `trellis_declaration` gains an optional `digest: {goal?: string (1–500 bytes),
  level?: "overview"|"standard"|"detailed"}`, which implies `includeBody`. The default level
  is `standard`. With a goal, the model digest is used; without one, the baseline.
- **Output.** `data.body.text` holds the method's signature line, then every kept block with
  its own lines, with one marker line per run of omitted lines (for example
  `    … 6 lines omitted`). `data.digest` holds `kind` (`model` or `baseline`), the reason
  when a requested model digest fell back, the goal used, the level, the kept and total
  block counts and `omittedLines`.
- **Fallback.** When a model digest was asked for but the decider is unavailable, not
  offered (no Metal), over its deadline, or the method is unsupported or over bounds, the
  answer is the baseline digest, with `kind: "baseline"` and the typed reason. If the
  baseline itself cannot be built (the method does not parse), the body is today's full
  body with the reason. This fallback is this note's proposal; the owner's answers do not
  name it.
- **Catalog cost.** The input adds a few hundred bytes to one default entry, which keeps it
  within the 4 KiB entry and 64 KiB default-frame budgets (#1590). The full-catalog cap goes
  to 512 KiB in #1726, with room to spare. `toolVersion` bumps.
- **Explore.** Explore's `source` aspect can take the same `digest` input in a later slice,
  within its 3 KiB and 8 KiB entry budgets.

**A generic default goal**, for example "Show the main steps of this method: the calls it
makes, the decisions that change its path, the state it changes and what it returns", would
let a goal-less request use the model. **That goal is out of distribution.** By owner
answer 4 it ships only if it measures at or above the baseline digest:

1. **Coverage.** On benchmark methods with several labelled goals, compare the generic
   goal's keep set, and the baseline digest's, with the union of blocks any goal keeps at
   standard. Report recall and compression for each.
2. **Agents.** In the #264 / #1377 agent benchmark, compare the full body, the baseline
   digest, the model digest with the generic goal and the model digest with the agent's
   goal. Measure tokens read and task success.

Until the generic goal clears that bar, a request without a goal gets the baseline digest.

### Determinism and tests

- **Determinism.** For one binary, bundle, backend and weight form, inference is expected to
  be deterministic, as MLX's 1e-7 self-test is. Gate 3 confirms it. Across backends and
  forms it is not. **Real-model probabilities are therefore never pinned in CI.**
- **CI tests** (default lanes, no weights):
  - The packet builder and heads are tested against golden JSON. The bundle's Python
    produced it once, offline, from synthetic methods. Committed goldens contain only
    synthetic code.
  - A tiny Gemma-4-shaped checkpoint tests the Candle forward. It has 2 owner layers,
    2 shared layers and hidden size 64, with random weights packed in MLX affine 8-bit, and
    is a few hundred KB. Its expected hidden states were produced once by the bundle's
    `torch_backend.py`. That is the same claim as voyage's tiny-architecture tests: it
    proves the code, not the real model.
  - A `FakeDecider` (test-support) returns deterministic probabilities from a fixed rule,
    for the Sequence and MCP integration tests: filtering, levels, typed unavailability,
    busy, deadline and cache keys.
- **The opt-in real-model lane.** An ignored test and the parity utility take
  `TRELLIS_DECIDER_BUNDLE`, as `TRELLIS_PARITY_MODEL_DIR` does for search, and fail when it
  is missing. They run locally on Metal and CPU under the heavy lock, never in CI.

### Licensing

- **The bundle.** Its code and fine-tuned checkpoint are labelled Apache 2.0, and its
  third-party notices cover adapted Transformers code.
- **MLX-LM** is MIT. Trellis uses none of its code; it ports the PyTorch reference, which is
  the bundle's own Apache 2.0 code.
- **The base model.** The model card for `google/gemma-4-E2B-it` states Apache 2.0 and links
  Google's Gemma 4 licence page. By owner answer 8, that statement at the pinned base
  revision `3e22461f` is a sufficient record.
- **What ships.** Trellis distributes none of the weights, converted forms included. Its
  ported code carries the Apache 2.0 attribution header that `qwen3.rs` uses for Candle,
  naming the bundle's release.

## Contract amendments

Each is a new file under `docs/amendments/`, with a one-line pointer at the rule it changes.

1. **local-topology: the decider runtime.** This is a new section beside the search model's
   paragraph in T02/T03. It covers:
   - the user-supplied pinned bundle, never downloaded or executed, with no converted copy
     on disk;
   - one daemon-wide owner, lazy load, the 600 s idle unload and the FIFO queue of 8;
   - the input bounds, the typed reasons and the in-memory caches;
   - backend selection with no silent fallback, as for search.

   Configured weights do not expand T00, the same sentence the search model has.
2. **sequence-slice-contract: the goal filter.** This adds the `goal` request field, the
   `goalLevel` and `goal` response fields, the frame-keeping rule, hop and exit exemptions,
   the visible-bound treatment and the status text. It amends "no model calls": a request
   with a `goal` may run the local decider, and a request without one never does.
3. **mcp-readonly-pilot-contract: the declaration digest.** This adds the `digest` input,
   the baseline and model digest bodies, `data.digest`, the Metal-only offer of the model
   digest, the fallback to the baseline with a typed reason, the catalog budget check and
   the `toolVersion` bump. The baseline part can land first, on its own.
4. **Settings.** `[decider]` joins `~/.config/trellis/config.toml`, whose parser rejects
   unknown keys today.

No new decision record is proposed: the owner's 2026-12-16 rulings plus these amendments
are the record. If the owner prefers a decision for "Trellis runs a local decision model"
(it is the second model after search), it would be Decision 0022.

## Staged implementation plan

Estimates are agent working time, before review.

0. **Reference inputs. Delivered 2026-12-16.** The private parity packet (see
   [Slice 0 is delivered](#slice-0-is-delivered-2026-12-16)) and the method text
   convention. What's left: the BF16 original, if the BF16-sourced Q8_0 diagnostic is
   wanted.
1. **Syntax packet builder and heads.** About 4–5 days.
   - Method text from the declaration node span, and the port of `extract`.
   - The syntax facts: the def/use and link logic for `depends_on`, `controls` from the
     block tree, `exits` from syntax and `unresolved` from native call sites, all from one
     admitted snapshot.
   - Request rendering and tokenization.
   - The readout, context, relevance and ordinal heads.
   - Golden tests, the `FakeDecider`, and gate stages 1, 2, 4, 5 and 6 against the packet.
   - Arm B's facts substituted into the reference requests and scored with the reference
     MLX run (the oracle), which gives an early read on the 85% bar before any Rust model
     exists.
2. **The Candle Gemma 4 E2B forward.** About 6–8 days.
   - The loader with pin verification, the MLX affine unpack to bf16, the Q8_0
     requantization, the memory-mapped embedding gathers and the packed forward.
   - The tiny-checkpoint test and the exporters for token IDs, hidden rows and responses.
   - Gate stages 3 and 7 on Metal and CPU, for bf16 and then Q8_0.
   - Arms A, B and D on the Rust model, plus the latency and memory report.
   - **Owner checkpoint:** gate and accuracy results before any product surface.
3. **Daemon service and CLI.** About 2–3 days. The `DeciderService`, configuration,
   `decider check` and `status`, typed reasons, the caches and the local-topology
   amendment.
4. **Sequence goal filter.** About 2–3 days, once arms B and D meet the 85% bar. The server
   annotation, browser controls, level switching, the CPU progress state and the sequence
   amendment.
5. **Agent digests.** About 3–4 days.
   - **5a: the baseline digest.** Needs only slice 1's block extraction, so it can land
     before slices 2–4. The declaration `digest` input, the catalog budget and the MCP
     amendment's baseline part.
   - **5b: the model digest.** The goal-driven digest on Metal, the fallback to the
     baseline, the generic-goal coverage measurement and the agent benchmark arms.
6. **CPU and Linux timing.** About 1 day. Measure the shipped weight form on Linux and
   macOS CPU and record latency for the browser filter's progress state.
7. **Semantic enrichment (optional, later).** About 2 days. `targets` from published
   producers and `effects`, measured as arm C. It is kept only if it doesn't lower
   accuracy or ranking and the changed blocks look right.

## Out of scope

- Shipping, downloading, mirroring or converting-to-disk any part of the bundle.
- Go: the model supports it, but Trellis does not index Go.
- Images, and the bundle's other variants (`score.py`'s 16 variants). Only the ordinal
  release path that `ordinal.py` runs is ported.
- A hosted model of any kind (ruling 2).
- A Python worker in the product (owner answer 1).
- Goal filtering of expanded callee bodies (owner answer 9).
- Fine-tuning or retraining.
