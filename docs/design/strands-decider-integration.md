# Design: the Strands diagram decider for Sequence and an agent method digest

**Status: proposed design, revised to the owner's answers and rulings of 2026-12-16 and to
the slice 0 data that arrived the same day. No product code is in this change.** The
contract text it needs is listed under [Contract amendments](#contract-amendments); each amendment lands as
its own file with the slice that needs it.

> **Summary (not part of the contract).** Design for running the local Strands diagram decider in Rust to filter Sequence diagrams and build goal-focused method digests.
> - The model runs locally and in-process; there is no hosted option, and the Python worker is only a development check. A digest that needs no model is the fallback.
> - [Amendment #1727](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md) replaced the model version, threshold and benchmark numbers, and reopened the choice of weight format.
> The rules below win.

**Contents**
- [The owner's rulings (2026-12-16)](#the-owners-rulings-2026-12-16)
- [What the bundle is](#what-the-bundle-is)
- [How Sequence works today](#how-sequence-works-today)
- [Method text and candidates](#method-text-and-candidates)
- [Which facts Trellis can supply](#which-facts-trellis-can-supply)
- [The Rust runtime](#the-rust-runtime)
- [Proposed design](#proposed-design)
- [Contract amendments](#contract-amendments)
- [Staged implementation plan](#staged-implementation-plan)
- [Out of scope](#out-of-scope)

## The owner's rulings (2026-12-16)

1. Trellis uses a locally run model, the **Strands diagram decider 1.0**, for:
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
7. **Memory.** Aim for Q8_0 (about 2 GB resident) if it passes the same parity gate, and
   unload after 10 minutes idle. The later rulings below refine this: Q8_0 converted from
   BF16 is the one product format, and bf16 is used only in development. *Correction:* the
   "about 2 GB" counted the decoder layers only. The whole 8-bit backbone is 4.58 GiB on
   disk, and Q8_0 of it is about the same, so plan for about 4.6 GiB resident plus
   runtime (see [Expected cost](#expected-cost)).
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

**Every quality number is the 8-bit model's (confirmed by the bundle's author, 2026-12-18).**
All of the author's comparisons ran the MLX 8-bit backbone, not BF16; the BF16 weights were
packaged separately, for the Rust port only. A fresh rerun of all 1,379 decisions, with the
8-bit backbone explicitly confirmed loaded, matched the original exactly:

| 1,379 decisions, 8-bit MLX | Result |
|---|---|
| Accuracy | 88.03% |
| Brier | 0.09014 |
| Goal ranking | 96.37% |
| Whole-goal p95 | 435 ms (461 ms in the original run) |
| Probabilities | identical to the saved ones |

So the reference Trellis matches is **the 8-bit model's probabilities**, which is what the
packet records, and 8-bit quantization of this backbone is already shown to keep the
model's accuracy. Q8_0 is another 8-bit quantization of the same backbone, so it is expected
to hold. That is an expectation, not a result: Candle Q8_0 is untested, and the
[parity gate](#parity-gate)'s shipping gate judges it against the 8-bit MLX reference with
stated bounds, never against BF16.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

### Later owner rulings: format, install and hosting (2026-12-16 and 2026-12-17)

These supersede the "user-supplied bundle" and "Trellis never downloads weights" parts of
the first draft, and refine answer 7.

1. **Q8_0 converted from the original BF16 weights** is the product format. SquashMerge
   does the conversion once. Re-quantizing from the MLX bundle is dropped.
2. **One version first:** Q8_0 on Candle, for both Metal and CPU. An Apple-Silicon MLX path
   is considered only if Candle Metal's p95 is too slow, around 1 s or more, as measured in
   slice 2.

The owner later (2026-12-18) made **the quantization level a parameter decided by
measurement**: Q8_0 is the default, and a 4-bit format is an option, chosen only if the
bundle's author's 4-bit results stay within agreed bounds of the 8-bit baseline. See
[The quantization level](#the-quantization-level-a-measured-parameter).

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

3. **Install.** The decider is optional. The installer offers it, and the CLI can add or
   change it later (`trellis decider install`, `enable`, `disable`, `check`). Trellis
   **downloads** the weights from a SquashMerge-hosted public location, pinned by SHA-256
   and versioned, into its local data directory.
4. **Hosting on Hugging Face (2026-12-17).** The artifact goes in a public model repository
   under a SquashMerge organization on Hugging Face, not on R2 or GitHub Releases. Trellis
   pins the repository's **commit revision**, never `main`, plus each file's SHA-256,
   compiled into the binary. The repository carries a model card. Offline install with
   `--from` stays. See [Hosting](#hosting).

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

5. **Publishing the weights publicly, as is, is fine.** Trellis uses the model only to score
   blocks, and the owner does not consider reverse engineering or extraction from the
   trained model a concern. The retained text-decoder backbone could still be run by a
   recipient for other purposes; the owner accepted that residual disclosure risk
   (2026-12-17). See
   [Publishing the weights](#publishing-the-weights-resolved-by-the-owner).

## What the bundle is

The bundle is a relocatable directory, `strands-diagram-decider-v1/` (about 4.6 GiB), with a
`SHA256SUMS` over every file and a `RELEASE.json` that names its head and backbone hashes.
It is offline and has no network code.

- **Backbone.** `checkpoint/model.safetensors` is a fine-tuned Gemma 4 E2B text decoder
  (`google/gemma-4-E2B-it`, base revision `3e22461f`), MLX affine 8-bit with group size 64.
  It holds the language model only: 1,096 tensors and 4.63 B parameters, of which about
  2.35 B are the per-layer embedding table, 0.40 B the token embedding table and about
  1.9 B the 35 decoder layers. Its file is 4.58 GiB (4.9 GB).
- **Heads.** They are small and stay at higher precision than the backbone:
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
  2026-12-16). See [Licensing](#licensing).

The MLX bundle is the **reference**, used for parity work only. Users never need it: they
install SquashMerge's [Q8_0 artifact](#the-q8_0-artifact).

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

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

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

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

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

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
- **The weights.** By the later owner rulings, the product format is **Q8_0 converted once
  from the original BF16 weights** (about 9.5 GB, multimodal; text tensors only are kept) by
  default, with a 4-bit level as a measured option
  ([The quantization level](#the-quantization-level-a-measured-parameter)).
  - **Q8_0.** GGML Q8_0 (32-value blocks, symmetric) for Candle's `QMatMul` on CPU and
    Metal, read from a GGUF file, which Candle loads directly. Q8_0 of this backbone is
    about the size of the MLX 8-bit one, 4.58 GiB: the decoder-layer matrices are about
    2.0 GB, and the two embedding tables, also Q8_0, add about 2.9 GB. The tables stay
    memory-mapped, and only the rows a request's tokens use are dequantized, as the
    reference does and as Trellis already does for voyage's token table (#1247). Q8_0 is
    **untested**: it ships only if it passes the parity gate against the 8-bit MLX
    reference.
  - **The heads are not quantized.** The readout stays bf16 and the context and ordinal
    heads stay at their stored f64 precision, as in the bundle.
  - **The heads were fitted on the MLX 8-bit backbone's hidden states.** A BF16-sourced
    Q8_0 backbone is a different quantization of the same BF16 weights, so its hidden
    states differ slightly from those the heads saw. The staged gate measures exactly that
    drift, against the 8-bit model's saved hidden rows and probabilities. BF16 is only the
    conversion's source; no BF16 output is a parity reference.
  - **bf16 from the MLX bundle (development only).** Dequantizing the MLX codes to bf16 as
    the PyTorch reference does gives byte-identical weights to that reference. Slice 2
    builds this form first, locally, to separate port errors from quantization error. It
    is never shipped.
  - **If Q8_0 fails the gate,** the slice does not ship and the gate's typed report goes to
    the owner, whose decision the fallbacks are. For example, keep the most sensitive
    matrices at bf16, or ship bf16 (about 9 GB to download).
  - There is no GGML type for MLX's affine 8-bit with group 64, so the MLX quantization
    itself can't be run in Candle without a custom kernel. That is not proposed.

  *Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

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
| M2 Max, Candle Metal | Q8_0 | about 0.5–1.5 s | Candle Metal at 1–3× MLX; to be measured |
| Linux or macOS CPU, Candle | Q8_0 | about 2–8 s | 0.3–1 TFLOP/s effective; to be measured |

**Memory: plan for about 4.6 GiB resident, plus runtime,** at the default level, or about
2.4 GiB plus runtime at a 4-bit level. That is the Q8_0 backbone, about
the size of the 4.58 GiB 8-bit one, plus the small heads, activations and caches. The
decoder layers (about 2.0 GB) are touched on every request. The memory-mapped embedding
tables (about 2.9 GB) are paged in as their rows are used, so the working set can be lower,
but the guidance, the installer and `check` use the full size. With the input bounds below,
attention needs about 0.5 GB at worst, using query-chunked attention.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

**The MLX question (ruling 2).** If Candle Metal's p95 per goal is around 1 s or more, an
optional Apple-Silicon MLX path is considered. It would need its own design, since Trellis
runs no Python in the product. Slice 2 measures and reports p50 and p95.

**Linux and other CPU-only hosts.** CPU works. CUDA is not a Trellis build target, so Linux
is CPU-only. By owner answer 5, a CPU-only host gets the browser Sequence filter, behind a
progress state, and not the model digest over MCP.

### Parity gate

This follows the owner-ratified voyage rule in shape: per-item bounds plus no regression in
aggregate. It is a proposal for ratification. It is run on CPU and on Metal, recorded
separately. The development bf16 form runs it first, to prove the port.

It has two parts, with different references, so that losses never add up:
- **The conversion check (numerics):** stages 1–7 below, against the reference packet that
  matches the artifact's [quantization level](#the-quantization-level-a-measured-parameter):
  the 8-bit packet for `q8_0`, or the bundle's author's 4-bit packet for a 4-bit level. It
  proves the Rust port and the conversion reproduce that level's model, per decision.
- **The shipping gate (quality):** the final Candle artifact, at either level, must meet the
  quality bounds below **independently, against the 8-bit MLX reference**. A 4-bit artifact
  is never judged against the 4-bit model's quality, so 4-bit loss and conversion loss can't
  accumulate past the bounds.

The product artifact ships only if it passes both.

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
| 7. End to end | The reference requests | The matching-level packet's recorded MLX outputs | See below |

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

Stage 7 is the full model with the reference's own packets, judged against the
matching-level packet's recorded MLX outputs (never BF16), with these tolerances:
- `compare.py --gate 0.05` passes: every probability is within 0.05 of MLX at all three
  levels, the bundle's own portable tolerance.
  - That command also fails on any changed minimum level. Five standard probabilities lie
    within 0.001 of a cutoff, so a correct port can flip one there.
  - A changed minimum level is therefore accepted only where the MLX probability lies
    within the run's measured maximum error of the cutoff. `--all` lists each one.
- The decision agrees with MLX on at least 99% of the 1,379 decisions at each level.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

**The shipping gate.** The Candle artifact's outputs on the same 1,379 decisions, compared
with the 8-bit MLX reference, whatever the artifact's level.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

<a id="quality-bounds"></a>**The quality bounds.** This is the single list of quality bounds;
the 4-bit [selection gate](#the-quantization-level-a-measured-parameter) uses it unchanged.
**These bounds are proposed, for the owner to confirm.** Accuracy, Brier and ranking are
one-sided floors against the 8-bit MLX reference, so doing better always passes; the
per-decision difference is an absolute bound.
- accuracy on the gold labels no more than 0.5 point below 8-bit MLX's 88.03% (default)
  and 87.74% (concise), so at least 87.53% and 87.24%;
- Brier no more than about 0.005 above 0.09014;
- goal ranking no more than 0.5 point below 96.37%, so at least 95.87%;
- the maximum per-decision probability difference from the 8-bit probabilities, at all three
  levels, no more than 0.05, with every changed minimum level listed.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

**When the shipping gate fails.** A 4-bit artifact that fails either part falls back to
`q8_0`, which then runs both parts itself. If `q8_0` fails too, the slice does not ship, and
the gate writes a typed report: the level, the part and stage, and the bound that failed,
with its measured value. What happens next is an owner decision.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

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

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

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

### The Q8_0 artifact

SquashMerge builds one versioned artifact, once, with a committed conversion tool:

- **Input:** the author's original BF16 checkpoint at a pinned commit, plus the release's
  trained heads and tokenizer.
- **Contents:**
  - `backbone.gguf`: the text decoder and both embedding tables in Q8_0, with the
    unquantized norms and scalars kept as stored;
  - the tokenizer files;
  - the active heads: the `original_net` readout and context, `ordinal.npz`, and
    `decision.json` and `decision_config.json`;
  - `LICENSE` and `NOTICE`, the latter saying what was converted (text tensors only, Q8_0);
  - `manifest.json`: the artifact version, the source commit, and each file's size and
    SHA-256.
- **Size:** about 4.6 GiB (4.9 GB), almost all of it `backbone.gguf`, about the size of the
  MLX 8-bit backbone. The heads are small and stay at their stored precision, not Q8_0.
- **Version:** `1.0.0-q8_0`, tied to the decider release and the conversion tool version.

The conversion is reproducible: the tool records its inputs' hashes, and running it again
gives byte-identical output. This section describes the default Q8_0 level; a 4-bit level
changes only the GGUF tensor type, the version suffix and the sizes.

### The quantization level: a measured parameter

The quantization level is a parameter of the conversion tool and of the artifact, not a
fixed choice. Exactly one level ships per decider release; Trellis pins that one artifact.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

| Level | Status | Disk (artifact) | Resident | Fresh-install disk check |
|---|---|---|---|---|
| `q8_0` | **Untested default** for Candle. The MLX 8-bit runs establish the reference, not Candle Q8_0 parity | about 4.6 GiB | about 4.6 GiB plus runtime | about 5.6 GiB free |
| `q4_k` or `q4_0` | Option: tried only if the selection gate passes, shipped only if the shipping gate passes | about 2.4 GiB | about 2.4 GiB plus runtime | about 3.4 GiB free |

- **The 4-bit format** is one Candle's `QMatMul` supports on Metal and CPU: Q4_K, or Q4_0 if
  Q4_K's results or kernels fall short. Whichever is chosen is converted from BF16 by the
  same tool. The heads stay at their stored precision at every level.
- **There are two separate gates.** Both use the
  [quality bounds](#quality-bounds) listed under the parity gate, unchanged, and both judge
  against the 8-bit MLX baseline. The selection gate has no bounds of its own.
  1. **Selection: is 4-bit even tried?** The bundle's author is measuring an MLX 4-bit
     backbone on the same 1,379 decisions. A 4-bit level is tried only if those MLX 4-bit
     results meet every quality bound against the 8-bit MLX baseline. If any bound fails,
     or the owner does not confirm them, the level stays `q8_0`.
  2. **Shipping: does the Candle artifact hold?** The final Candle artifact, at either
     level, must independently meet the same bounds against the 8-bit MLX reference
     ([the shipping gate](#parity-gate)). Passing selection does not count toward it, so
     no cumulative loss is allowed. A selected 4-bit artifact that fails falls back to
     `q8_0`, which runs the same gate. If `q8_0` also fails, the slice does not ship and
     gets a typed report.

     *Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

- **Per-decision parity follows the level; quality never does.** The
  [conversion check](#parity-gate) runs against the reference packet that matches the
  level: the 8-bit packet for `q8_0`, or the author's 4-bit packet (the same requests with
  the 4-bit model's saved hidden rows and probabilities) for a 4-bit level. That checks
  numerics only. The quality bounds are always against 8-bit MLX, never against another
  level's outputs or against BF16.
- **What follows from the level:** the artifact version suffix (`1.0.0-q8_0` or, for
  example, `1.0.0-q4_k`), its pinned sizes and digests, the disk check, the installer's
  memory figure, and slice 2's latency and memory measurement.

### Hosting

**Hugging Face, by owner ruling.** The artifact is a public model repository under a
SquashMerge organization, for example `SquashMerge/strands-diagram-decider`.

*Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

- **Large files.** The Hub stores large files through its LFS and Xet backends, far above
  the artifact's 4.6 GiB, so `backbone.gguf` is one file and needs no splitting. GitHub Pages
  (100 MB per file) and Releases (2 GiB per asset) would not hold it whole.
- **Resumable.** `https://huggingface.co/<repo>/resolve/<revision>/<file>` redirects to
  storage that serves HTTP range requests, so an interrupted download resumes.
- **Pinned.** Trellis pins the repository's 40-hex **commit revision**, never `main` or a
  tag, plus each file's size and SHA-256. All of these are compiled into the binary. A tag
  such as `v1.0.0-q8_0` may mark the commit for people, but Trellis never resolves it. If
  the repository is later changed or force-pushed, a pinned install either gets the same
  bytes or fails verification. It never gets different weights.
- **The model card** is the repository's `README.md`:
  - metadata: `license: apache-2.0`, and `base_model: google/gemma-4-E2B-it`;
  - what the model does: it scores which blocks of a method belong in a sequence diagram
    for a given goal, at three detail levels, as a block-relevance scorer rather than a
    text generator;
  - how Trellis uses it, and the input and output contract;
  - the `NOTICE` text: it is converted from the fine-tuned BF16 checkpoint to text-only
    Q8_0 GGUF, with the tool version;
  - the parity and accuracy results in aggregate.

  The card names no training corpus or repository.

**The download client: plain HTTPS, not `hf-hub`.** Trellis already downloads the search
model from the Hub with `reqwest` and `resolve/<revision>/<file>` URLs
(`src/model_management.rs`). The decider reuses that client and adds range resume. The
`hf-hub` crate would add a dependency with its own cache layout under
`~/.cache/huggingface` and its own resume and verification behaviour. Trellis would still
need its own staging, compiled pins and atomic publish on top. So the smaller choice that
keeps the resumable-and-verified requirements is plain HTTPS.

### Publishing the weights (resolved by the owner)

The model was fine-tuned partly on private source methods, which raised the question of
whether public weights could expose that training data. **The owner ruled on 2026-12-16 that
publishing the weights publicly, as is, is fine,** and confirmed it on 2026-12-17 when
choosing Hugging Face. The owner's reason: Trellis uses the model only to score blocks for a
goal, and the owner does not consider reverse engineering or extraction from the trained
model a concern.

**The residual risk, accepted.** Block scoring is how Trellis uses the checkpoint, not a
limit on what a recipient of the public checkpoint can do with it. The artifact keeps
Gemma's full text-decoder backbone, and its token embedding table also serves as Gemma's
output layer (tied embeddings). So someone could in principle run the published weights as a
text generator, or probe them, beyond Trellis's block scoring, and whatever they retained of
the private training methods could in principle surface that way. The owner's approval is
acceptance of that residual disclosure risk, not a finding that it is absent. Neither
retraining nor an authenticated download is planned.

### Install, enable and remove

The CLI follows `trellis model install` for the search model (`src/model_management.rs`): a
pinned descriptor compiled into the binary, a management lock, a staged directory published
atomically, and nothing executed from the download.

- **`trellis decider install`** downloads the pinned artifact from the Hugging Face
  repository at its pinned commit revision into
  `<data>/models/strands-diagram-decider/1.0.0-q8_0/`.
  - **Disk check.** Before writing anything, it checks free space on the data volume
    against the bytes it still has to write, plus a margin of 10% of the artifact's size
    and at least 1 GiB. If there isn't enough it fails `insufficient_disk` and writes
    nothing. A fresh install needs about 5.6 GiB free for the default Q8_0 artifact
    (about 4.6 GiB), or about 3.4 GiB for a 4-bit one (about 2.4 GiB).
    - **Reusable staging counts.** The bytes still to write are, per file, its pinned size
      minus what is reusable in staging. A `.partial` no longer than its pinned size is
      reusable up to its current length. A file already at its pinned size is reusable
      only once its SHA-256 matches. A longer partial, or a full-size one that fails its
      hash, is deleted first and counts as nothing.
    - **So a retry fits where the first attempt did.** A volume that passed the first check
      and has since received part of the artifact still passes a retry, because the
      remaining bytes plus the same margin are no more than the full size plus the margin.
      On a fresh install, nothing is reusable and the check is the full size plus margin.
  - **Resumable.** It downloads into a staging directory, one `.partial` file per artifact
    file. A rerun resumes each file with an HTTP range request (`Range: bytes=<length>-`)
    from its current length, after hashing the bytes already there.
    - **Appended only on an exact match.** Bytes are appended only from a `206 Partial
      Content` whose `Content-Range` starts at exactly the partial's length and whose total
      is the file's pinned size.
    - **A server that ignores the range.** A `200 OK` to a range request carries the whole
      file, so that file restarts from byte 0. Its partial is discarded, the disk check is
      rerun with that file's full pinned size counted as still to write, and the download
      fails `insufficient_disk` if it no longer fits. Otherwise the body is written to a
      fresh partial.
    - **A wrong range.** A `206` with any other start or total, or any other status, is a
      failed response: nothing from it is appended, the partial is left as it was, and the
      install fails typed. A rerun tries again.
  - **Bounded.** Each stream is limited to its pinned size. Connect and stall timeouts are
    the same as search's (15 s and 30 s), and there is no total deadline while it makes
    progress.
  - **Verified.** Exact size and SHA-256 must match for every file before the staged
    directory is renamed into place. A mismatch deletes that file's partial and fails
    typed; it is never repaired in place.
  - **Idempotent.** An existing valid install is verified without fetching.
- **Offline or air-gapped:** `trellis decider install --from <path>` takes the same
  artifact, as a directory or a tar file obtained elsewhere. The same pins and checks apply,
  with no network access.
- **`enable` and `disable`** set `[decider] enabled` in `~/.config/trellis/config.toml`.
  `install` offers to enable; `remove` disables. Like search's configuration, a change
  applies at the next daemon start, and the report prints the restart command.
- **`remove`** renames the installed directory aside, then deletes it, so no reader sees a
  half-removed install, and it disables the decider. A running daemon may keep the loaded
  model until it unloads or restarts.
- **`check`** talks to no daemon:
  1. it verifies the installed files against the pins;
  2. it loads the model on the selected backend;
  3. it scores the release's synthetic smoke goals against their saved values, under the
     gate's per-block bound;
  4. it reports the backend, the load time, the peak resident memory and the per-goal
     latency.
- **`status`** asks the daemon whether the model is loaded, its idle deadline and its last
  failure.
- **The installer.** `trellis install` (agent setup) gains an optional decider step. It
  shows the download size, the free disk space and the memory the decider needs (about
  4.6 GiB plus runtime at Q8_0, about 2.4 GiB at 4-bit) and asks; `--decider` and
  `--no-decider` answer it without a prompt. Today the installer writes only agent client
  files, so this is an amendment to its contract. It never runs without consent, and
  declining leaves the decider off.

**Threat model.** The download is untrusted network content. It is bounded by the pinned
sizes, verified by hashes compiled into the binary, and only ever loaded as tensors and
JSON, never executed. That is T00's untrusted-input rule; no signing is needed beyond the
compiled pins.

### Configuration

```toml
# ~/.config/trellis/config.toml
[decider]
enabled = true          # written by `trellis decider enable` or `disable`; absent = off
backend = "auto"        # auto | cpu | metal
```

`TRELLIS_DECIDER_MODEL` (a directory holding an artifact) and `TRELLIS_DECIDER_BACKEND` are
development overrides, as for search. Configuration is daemon-wide and read at startup.

**Pin.** Trellis pins one artifact version: its manifest's per-file sizes and SHA-256
digests. A missing file, a different version or a digest mismatch makes the decider
unavailable, with a typed reason. Hashing about 4.6 GiB takes seconds, so it is done at
install, at `check` and once per model load, never per request.

**Typed unavailability.** Every consumer gets one closed reason:
- `not_installed`;
- `disabled`;
- `artifact_invalid` (version, size or digest);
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
  `daemon stop` (owner answer 7). Both models may be resident at once. The decider needs
  about 4.6 GiB plus runtime while loaded at Q8_0, or about 2.4 GiB at 4-bit. On a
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
  goal text's exact bytes, the pinned artifact version and the backend, because probabilities differ
  slightly between backends.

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
  `goal: {state, reason?, mode, threshold, blocks, kept: {overview, standard, detailed},
  capped: {overview, standard, detailed, all}}`.
  Every other DTO field keeps its meaning.
- **Bounds.** Goal-hidden steps don't count toward the visible bound, as incidental steps
  don't (#536). The status line says "N steps outside the goal hidden (model filter, not
  proof)".
- **One response, a bounded view per level.** Today `cap_visible` keeps a pre-order prefix
  up to the bound's last shown step and drops the rest. With a goal, a single prefix can't
  serve every level: capped for All, goal-hidden steps early in the body would crowd out
  kept steps later on, which Overview should show; capped for Overview, the response could
  run far past All's bound. So, with a goal, the server caps once for all four levels:
  - **The rule.** It walks the steps in the same pre-order with one room counter per level
    (Overview, Standard, Detailed, All), each starting at today's limit (`MAX_STEPS`, or
    `SEED_STEPS` for a seed that reserves room for callee bodies). A step drawable at a
    level spends that level's room. A step is kept in the response when it is drawable at
    some level whose room is not yet spent; a step whose levels are all spent is dropped,
    with everything it nests. Incidentally hidden steps are kept or dropped as today,
    relative to the last level still with room.
  - **Why that is enough.** For every level, the response contains the prefix that
    `cap_visible` would keep for that level alone. It may hold more of a finer level's
    steps, kept for a sparser level, but never fewer. A step drawable at a level is also
    drawable at every finer one, and a frame is drawable wherever a step it nests is, so
    dropping a step never removes a step that another level still needs. The response holds
    at most four times the limit of drawable steps.
  - **The browser.** At a level, it applies the same count: it draws the steps drawable
    there, in pre-order, up to the limit, which recovers exactly that level's prefix. It
    needs no other request and no other data.
  - **The warning per level.** `goal.capped: {overview, standard, detailed, all}` says
    which levels hit the bound, and the browser shows today's bound warning only at those
    levels. The view's own `limit` and warnings describe All, as they do without a goal.
  - Without a goal, or with `goal.state: "unavailable"`, `cap_visible` runs as today.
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
  `TRELLIS_DECIDER_MODEL` (the Q8_0 artifact) and, for the development bf16 form, the MLX
  bundle's path, as `TRELLIS_PARITY_MODEL_DIR` does for search. They fail when either is
  missing. They run locally on Metal and CPU under the heavy lock, never in CI.

### Licensing

- **The bundle.** Its code and fine-tuned checkpoint are labelled Apache 2.0, and its
  third-party notices cover adapted Transformers code.
- **MLX-LM** is MIT. Trellis uses none of its code; it ports the PyTorch reference, which is
  the bundle's own Apache 2.0 code.
- **The base model.** The model card for `google/gemma-4-E2B-it` states Apache 2.0 and links
  Google's Gemma 4 licence page. By owner answer 8, that statement at the pinned base
  revision `3e22461f` is a sufficient record.
- **What ships.** SquashMerge distributes a converted derivative: the BF16 fine-tune,
  converted to text-only Q8_0. Apache 2.0 allows that with the licence, the notices and a
  statement of the changes, so the artifact carries `LICENSE` and a `NOTICE` that names the
  conversion. Trellis's ported code carries the Apache 2.0 attribution header that
  `qwen3.rs` uses for Candle, naming the decider release.
- **The private training data** is a separate question from the licence. The owner
  resolved it: [publish as is](#publishing-the-weights-resolved-by-the-owner).

## Contract amendments

Each is a new file under `docs/amendments/`, with a one-line pointer at the rule it changes.

1. **local-topology: the decider runtime.** This is a new section beside the search model's
   paragraph in T02/T03. It covers:
   - the pinned Q8_0 artifact: downloaded only by an explicit install, from the pinned
     Hugging Face commit revision, or installed offline from a local file; verified by
     compiled-in pins and never executed;
   - one daemon-wide owner, lazy load, the 600 s idle unload and the FIFO queue of 8;
   - the input bounds, the typed reasons and the in-memory caches;
   - backend selection with no silent fallback, as for search.

   Downloaded weights do not expand T00, the same sentence the search model has.
2. **sequence-slice-contract: the goal filter.** This adds the `goal` request field, the
   `goalLevel` and `goal` response fields, the frame-keeping rule, hop and exit exemptions,
   the visible-bound treatment (the per-level cap and `goal.capped`) and the status text.
   It amends "no model calls": a request with a `goal` may run the local decider, and a
   request without one never does.
3. **mcp-readonly-pilot-contract: the declaration digest.** This adds the `digest` input,
   the baseline and model digest bodies, `data.digest`, the Metal-only offer of the model
   digest, the fallback to the baseline with a typed reason, the catalog budget check and
   the `toolVersion` bump. The baseline part can land first, on its own.
4. **Settings.** `[decider]` joins `~/.config/trellis/config.toml`, whose parser rejects
   unknown keys today.
5. **agent-install: the decider step.** `trellis install` may download the decider artifact
   and write `[decider]` configuration, after asking. Today the installer writes only agent
   client files and never Trellis state.

No new decision record is proposed: the owner's 2026-12-16 rulings plus these amendments
are the record. If the owner prefers a decision for "Trellis runs a local decision model"
(it is the second model after search), it would be Decision 0022.

## Staged implementation plan

Estimates are agent working time, before review.

0. **Reference inputs. Delivered 2026-12-16.** This is the private parity packet (see
   [Slice 0 is delivered](#slice-0-is-delivered-2026-12-16)) and the method text
   convention. What's left: copying the original BF16 weights from the source machine,
   which slice 2's conversion needs.
1. **Syntax packet builder and heads.** About 4–5 days.
   - Method text from the declaration node span, and the port of `extract`.
   - The syntax facts, all from one admitted snapshot:
     - the def/use and link logic for `depends_on`;
     - `controls` from the block tree;
     - `exits` from syntax;
     - `unresolved` from native call sites.
   - Request rendering and tokenization.
   - The readout, context, relevance and ordinal heads.
   - Golden tests, the `FakeDecider`, and gate stages 1, 2, 4, 5 and 6 against the packet.

   *Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

   - Arm B's facts substituted into the reference requests and scored with the reference
     MLX run (the oracle). This gives an early read on the 85% bar before any Rust model
     exists.
2. **The Candle Gemma 4 E2B forward and the Q8_0 conversion.** About 7–9 days.
   - **The development bf16 form:** the MLX unpack, the memory-mapped embedding gathers and
     the packed forward, proved by the tiny-checkpoint test and gate stages 3 and 7.
   - **The conversion tool:** BF16 to the text-only GGUF artifact at a given quantization
     level (Q8_0 by default, or the 4-bit format if the measurement chooses it),
     reproducible, and run once locally.
   - **The quantized loader:** the conversion check's stages 3 and 7 against the
     matching-level packet, and the shipping gate against 8-bit MLX, on Metal and CPU;
     then arms A, B and D. A 4-bit artifact that fails falls back to `q8_0`.
   - **Measurement:** p50 and p95 latency and memory. If Metal's p95 is around 1 s or more,
     that triggers the MLX question (ruling 2).
   - **Owner checkpoint:** gate, accuracy and latency results before any product surface.

   *Amended by [#1727: the v2 reference, confirmed quality bounds and the open Candle format](../amendments/strands-decider-integration/1727-v2-reference-and-bounds.md).*

3. **Install and download.** About 3–4 days.
   - `trellis decider install` (resumable, verified, with the disk check), `--from` for
     offline installs, `enable`, `disable`, `remove`, `check` and `status`.
   - The installer step and the agent-install amendment.
   - Tested against a local HTTP server and a local artifact, so it does not wait on
     hosting.
4. **Publish to Hugging Face.** About 1 day.
   - Create the public model repository under the SquashMerge organization.
   - Write the model card and `NOTICE`.
   - Upload the artifact, and record the resulting commit revision.
   - Compile that revision and the per-file sizes and SHA-256 digests into Trellis.
   - Run `trellis decider install` against it on a clean machine, on macOS (Metal) and
     Linux (CPU).
5. **Daemon service.** About 2–3 days. The `DeciderService`, configuration, typed reasons,
   the caches and the local-topology amendment.
6. **Sequence goal filter.** About 2–3 days, once arms B and D meet the 85% bar. The server
   annotation, the per-level cap, browser controls, level switching, the CPU progress state
   and the sequence amendment.
   - **An over-cap level-switch test.** A seed body longer than the bound, whose early steps
     are goal-hidden and whose kept steps come after All's bound. The one response must
     draw those kept steps at Overview, draw exactly today's capped prefix with the bound
     warning at All, and switch between the levels in both directions without another
     request.
7. **Agent digests.** About 3–4 days.
   - **7a: the baseline digest.** It needs only slice 1's block extraction, so it can land
     before slices 2–6. It covers the declaration `digest` input, the catalog budget and the
     MCP amendment's baseline part.
   - **7b: the model digest.** The goal-driven digest on Metal, the fallback to the
     baseline, the generic-goal coverage measurement and the agent benchmark arms.
8. **Linux timing.** About 1 day. Measure Q8_0 on Linux CPU, and record its latency for the
   browser filter's progress state.
9. **Semantic enrichment (optional, later).** About 2 days. `targets` from published
   producers and `effects`, measured as arm C. Kept only if it does not lower accuracy or
   ranking and the changed blocks look right.

## Out of scope

- Shipping the MLX bundle, or downloading anything other than the one pinned artifact at
  the chosen quantization level.
- Go: the model supports it, but Trellis does not index Go.
- Images, and the bundle's other variants (`score.py`'s 16 variants). Only the ordinal
  release path that `ordinal.py` runs is ported.
- A hosted model of any kind (ruling 2).
- A Python worker in the product (owner answer 1).
- Goal filtering of expanded callee bodies (owner answer 9).
- Fine-tuning or retraining.
