# Amendment (#1727): the v2 reference, confirmed quality bounds and the open Candle format

- **Issue:** [#1727](https://github.com/SquashMerge/trellis/issues/1727)
- **Owner ruling:** 2026-12-18, relayed by the supervisor: the decider was retrained and a v2 package replaces v1; the quality bounds are confirmed; the per-decision bound measures port fidelity, each Candle model against its own MLX outputs, while accuracy, Brier and ranking are judged against the v2 4/8 baseline; both v2 variants go on Hugging Face once they run under Candle and pass the shipping gate; the format and memory choice waits for a benchmark of (a) and (b).
- **Date:** 2026-12-18
- **Ratification:** Ratified by the owner on 2026-12-18 for four points only: the quality bounds, how the per-decision bound applies (each model against its own MLX outputs), the v2 4/8 baseline as the reference, and publishing both v2 variants to Hugging Face. Everything else here is proposed: the Candle weight format and the memory target are open until the owner decides on a benchmark of (a) and (b), and the compact default is a candidate (see [Open questions](#open-questions))
- **Amends:** [Slice 0 is delivered](../../design/strands-decider-integration.md#slice-0-is-delivered-2026-12-16), [Later owner rulings](../../design/strands-decider-integration.md#later-owner-rulings-format-install-and-hosting-2026-12-16-and-2026-12-17), [What the bundle is](../../design/strands-decider-integration.md#what-the-bundle-is), [Its contract](../../design/strands-decider-integration.md#its-contract), [Measured behaviour](../../design/strands-decider-integration.md#measured-behaviour), [Can the decider run the same way?](../../design/strands-decider-integration.md#can-the-decider-run-the-same-way), [Expected cost](../../design/strands-decider-integration.md#expected-cost), [Parity gate](../../design/strands-decider-integration.md#parity-gate), [Quality bounds](../../design/strands-decider-integration.md#quality-bounds), [Accuracy with Trellis's facts](../../design/strands-decider-integration.md#accuracy-with-trelliss-facts), [The quantization level](../../design/strands-decider-integration.md#the-quantization-level-a-measured-parameter), [Hosting](../../design/strands-decider-integration.md#hosting), [Staged implementation plan](../../design/strands-decider-integration.md#staged-implementation-plan)

This amends the design note for the Strands decider. It supersedes the note's v1 numbers,
its v1 threshold, its "proposed" status for the quality bounds and its fixed Q8_0 product
format, wherever they appear. The rest of the note stands.

## Why

On a larger benchmark the v1 8-bit model scored about 84.7%, not the 88.03% the note
records for the smaller one. The model was retrained, and the bundle's author delivered a
v2 package: two inference variants that share one head and one set of adapters, and a new
private parity packet. The private v2 parity packet stays outside Git, as the v1 packet
did, and this amendment quotes only aggregates from it.

## The v2 benchmark

The v2 benchmark has 96 goals and 1,564 decisions across Rust, Java, TypeScript,
JavaScript, Python and Go, with 526 paired goal contrasts for ranking. It replaces the v1
benchmark of 94 goals and 1,379 decisions. Accuracy is the standard-level probability at
the default cutoff against the gold labels, as before.

## The reference is the v2 4/8 baseline (ratified)

The v2 **4/8 mixed baseline** is the reference that Trellis matches. Its MLX results on the
v2 benchmark, three uncached rounds of 96 whole goals on Apple Silicon:

| v2 4/8 baseline, MLX | Result |
|---|---:|
| Accuracy (default cutoff) | 86.76% (1,357 / 1,564) |
| Accuracy (concise cutoff) | 87.21% |
| Brier | 0.090312 |
| Goal ranking | 96.20% (506 / 526) |
| Precision / recall | 81.78% / 90.17% |
| Whole-goal p95 | 451 ms |
| On disk / peak memory | 3.34 GiB / 6.47 GiB |

A replay of the packet's archived head inputs through the head alone reproduces every
probability of both variants exactly.

**The v1 numbers are superseded.** The 88.03% accuracy, 0.09014 Brier and 96.37% ranking
of the v1 8-bit model, the 1,379-decision tables and the v1 fact ablation describe a model
that scored about 84.7% on the larger sample. They are kept in the note as history only.
No gate, bound or ship bar is judged against them. The ablation is to be rerun on v2
before it is cited again; the 85% ship bar itself is unchanged.

## The compact variant is the candidate default

The **compact** variant is the candidate default for Trellis. Its MLX results on the same
benchmark:

| v2 compact, MLX | Result | Against the baseline |
|---|---:|---|
| Accuracy (default cutoff) | 86.51% (1,353 / 1,564) | 0.26 point lower |
| Accuracy (concise cutoff) | 87.15% | 0.06 point lower |
| Brier | 0.090297 | slightly better |
| Goal ranking | 96.20% (506 / 526) | equal |
| Precision / recall | 80.95% / 90.90% | |
| Whole-goal p95 | 444 ms | |
| On disk / peak memory | about 2.5 GiB / 4.38 GiB | |

It meets the accuracy, Brier and ranking bounds against the baseline. Its probabilities
are not within 0.05 of the baseline's (the largest difference is 0.237, and 72 minimum
levels differ), and they need not be: the per-decision bound measures port fidelity, so
compact's Candle port is held to compact's own MLX outputs (see the bounds below).

**Sizes.** As packaged, compact is about 2.5 GiB on disk and under 4.5 GiB resident at
peak. The baseline is about 3.3 GiB on disk and 6.5 GiB at peak. These are the MLX
package's figures. The Candle form's sizes follow from the format choice below, and the
installer, the disk check and the memory guidance use the shipped form's measured sizes.

## The quality bounds are confirmed (ratified)

The owner confirmed the bounds on 2026-12-18; they are no longer proposed. They are now
measured against the v2 4/8 baseline:

- accuracy no more than 0.5 point below the baseline: at least 86.26% at the default cutoff
  and 86.71% at the concise cutoff;
- Brier no more than about 0.005 above the baseline: at most about 0.0953;
- goal ranking no more than 0.5 point below the baseline: at least 95.70%;
- the maximum per-decision probability difference, at all three levels, no more than 0.05,
  with every changed minimum level listed.

Accuracy, Brier and ranking stay one-sided, so doing better always passes. They judge each
published variant's Candle outputs against the v2 4/8 baseline.

**The per-decision bound measures port fidelity (owner ruling, 2026-12-18).** The 0.05
bound compares each Candle model with **its own** recorded MLX outputs in the private v2
parity packet: the baseline's port with the baseline, and compact's port with compact. It
is never applied between the two variants. So the shipping gate for a variant is the
per-decision bound against its own MLX model, plus accuracy, Brier and ranking against the
baseline. The 4-bit selection gate is replaced: the bundle's author has
already measured both v2 variants, so the question is no longer whether a 4-bit level is
tried, but which variants pass.

## The threshold is 0.3807840675461839

The default cutoff is **0.3807840675461839**, read from the release's `decision.json`, with
`>=` as the comparison. The concise cutoff, 0.5222297754730401, is carried over from v1. The
v1 default of 0.5 would change the v2 release's decisions and is not used. On v2, three
cumulative probabilities of each variant lie within 0.001 of the default cutoff, so a
correct port can still flip one there; the stage 7 rule for such flips is unchanged.

## The heads and adapters follow the v2 port notes

The v2 package's Rust port notes describe its layout, and the port follows them rather than
the v1 description in [What the bundle is](../../design/strands-decider-integration.md#what-the-bundle-is):

- **The backbone** is the same Gemma 4 E2B text decoder, MLX affine quantized. The weights
  are unsigned codes times a group scale plus a group bias, with the three tensors read
  together:

  | Component | Baseline | Compact |
  |---|---|---|
  | Token embeddings | 4-bit, group 64 | 4-bit, group 64 |
  | Per-layer token embeddings | 4-bit, group 64 | 2-bit, group 128, plus 4-bit priority replacement rows |
  | Attention and per-layer projections | 8-bit, group 64 | 8-bit, group 64 |
  | MLPs, layers 0–14 | 8-bit, group 64 | 8-bit, group 64 |
  | MLPs, layers 15–34 | 8-bit, group 64 | 6-bit, group 64 |

  For compact, a separate priority table lists token IDs whose per-layer embedding row is
  replaced whole by a 4-bit row; other tokens index the 2-bit table.
- **Four LoRA adapters**, mutually exclusive and each complete, are selected by language:
  one for Rust, Java and JavaScript, one for Go, one for Python and one for TypeScript. The
  port switches between them and never stacks them. They cover the K/V projections of
  layers 13–14 and the Q/O projections of layers 16–19.
- **One ordered head**, shared by both variants, replaces the v1 ordinal head
  (`ordinal.npz`). It is a three-member ensemble over the 137 block features, plus a probe
  on the pooled hidden row rounded to BF16, with a goal-wide mean inside each goal and three
  ordered logits per block. The steps before it are as in v1: the two-code readout over the
  BF16-rounded pooled row, and the 137 context, relevance and evidence features built from
  the readout probabilities. Only the final head changes, and it also reads the pooled
  row.

## The staged checks for v2

The staged gate keeps its seven stages, adjusted to what the private v2 parity packet holds
and to the v2 head. It holds the requests, each block's 137 features, its BF16-rounded
pooled row, its base score and the recorded outputs. It holds no token IDs and no readout
logits.

| Stage | v2 check |
|---|---|
| 1. Packet | Unchanged: the v2 requests, byte-identical. |
| 2. Token IDs | The packet saves none. The reference IDs come from the package's own prompt code, run offline as the development oracle. Identical. |
| 3. Hidden states | The Rust pooled rows, rounded to BF16, against the packet's 1,564 × 1,536 pooled rows: per-row cosine ≥ 0.999, with the maximum absolute error recorded. Then they go through the reference head, and the drift is reported. |
| 4. Readout | Still the two-code readout over the BF16-rounded pooled row. With no saved logits, it is checked through the readout probability that each block's first feature carries, from the packet's own pooled rows: within 1e-9, compared as the decoded probability, not as the stored clipped log-odds. |
| 5. Head features | The 137 features and the base score per block, from the packet's pooled rows and the readout probabilities: within 1e-9. |
| 6. Level probabilities | The ordered head on the packet's features, pooled rows and base scores, against the recorded `p_keep` at each of the three levels, as `compare.py` checks it: within 1e-9, with no changed minimum level. |
| 7. End to end | Each variant's Candle port against that variant's own recorded outputs, with both of the design's stage 7 criteria, scaled to v2: every `p_keep` within 0.05 at all three levels (the per-decision bound above), and, at each level, at least 99% of the 1,564 decisions agreeing, so at least 1,549 (at most 15 flips). The cutoff-flip rule is unchanged. |

The v1 stages that named the readout logits and the `ordinal.npz` level logits no longer
apply. **Slice 1 (#1729) landed without the readout and head code**, so its plan text for
"the readout, context, relevance and ordinal heads" and "gate stages 1, 2, 4, 5 and 6" is
superseded for v2 by this table. That work belongs to the slice that ports the head, and it
uses the v2 ordered head and `teacher.npz`, not `ordinal.npz`.

## When a variant fails the gate

There is no `q8_0` fallback in v2. The baseline and compact variants are each qualified
**independently**, in the Candle format the owner selects from the benchmark:

- A variant that fails the shipping gate is not shipped. The other can ship alone.
- If both fail, nothing ships. The gate writes a typed report for each: the variant, the
  part and stage, and the bound that failed, with its measured value. The decision goes to
  the owner.

This replaces the v1 rule that a failed 4-bit artifact fell back to `q8_0`.

## The Candle format is open, decided by the slice 2 spike

Candle's quantized path reads GGUF, not MLX affine. The v1 note fixed Q8_0 converted from
BF16 as the one product format; v2 mixes 2-, 4-, 6- and 8-bit groups, so that is now one of
three candidate paths:

- **(a) An exact MLX-affine port, dequantized at load.** The Candle model reads the MLX
  codes, scales and biases and dequantizes them to a float type when it loads. It runs
  exactly the published weights, so the conversion check isolates port error, at the cost
  of resident memory well above the MLX figures.
- **(b) A custom affine kernel.** The Candle model keeps the MLX packing in memory and
  multiplies with its own CPU and Metal kernels. It has MLX-like memory, and the kernels
  are Trellis's to write and maintain.
- **(c) GGUF requantized from BF16.** The existing plan: the conversion tool requantizes the
  original BF16 weights into GGUF types that Candle's `QMatMul` runs. It is a different
  quantization from the reference, so it must pass the shipping gate independently, as the
  note already requires.

The slice 2 spike found that no GGUF type holds 6- or 8-bit affine weights, so (c) can only
be a requantization. The owner asked (2026-12-18) for an end-to-end benchmark of (a) and of
a narrow form of (b), which keeps the weights packed and unpacks each layer into reused f16
scratch just before it runs, on both variants: load time, peak resident memory, latency,
port fidelity and quality. The owner decides the format and the memory target from it. Until then, Q8_0 is no longer the fixed product format, and the note's
"a custom kernel is not proposed" no longer holds.

## Hosting: both variants

Both v2 variants, the baseline and compact, go on Hugging Face, each once it runs under
Candle and passes the shipping gate. This replaces "exactly one level ships per decider
release": Trellis pins one variant as its default artifact, and the other is published
beside it, pinned by the same commit revision, file sizes and SHA-256 digests. Each
variant's model card states its own measured results.

## Open questions

These need an owner decision; nothing here ratifies them.

1. **The Candle format and the memory target:** the owner decides after a benchmark of
   (a) and a narrow form of (b), a per-layer dequant kernel, on both variants.
2. **The default variant.** Compact, as the candidate, once its Candle form passes.
