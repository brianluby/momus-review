# Jeeves finding explanations and Momus adaptation feasibility

Research for Veans project 15 [#53](https://kanban.luby.us/tasks/1327), inspected 2026-09-30 Pacific / 2026-10-01 UTC. The held-out product benchmark belongs to [#54](https://kanban.luby.us/tasks/1328).

## Recommendation and evidence boundary

**Go for an opt-in, reviewer-facing integration experiment and label collection. No-go for production adoption, a claimed explanation-quality improvement, or an adaptation run on this machine today.** The decision wire format is compatible at the parser level. Source-specific explanations are plausible, but Jeeves's returned reasoning is unconstrained text, not verified evidence. Current Momus ignores it. No live Jeeves judgment or trained model was evaluated in this investigation; there is no measured accuracy, calibration, causal-faithfulness or explanation-quality improvement.

Stock Jeeves SFT adapts LoRA and the pointer head through a decision loss. It does **not** supervise reviewer-written explanation tokens. Released fused weights can plausibly be the frozen base for a new adapter, but initializing the released head requires a small explicit training-loader extension. Teaching concise explanations also requires a dataset/teacher-forcing loss extension. These are proposals, not tested checkpoint round trips.

Only research files and a mock-backed integration test were added. Production defaults, suppression, finding probabilities/severity, approval behavior and publishing were not changed. No JevBench, Jev-versus-Jeeves campaign, product benchmark, full data preparation, weight download or training pipeline was run. In particular, upstream `run.sh` includes `jevbench.py` and must not be used for this task.

## Source identities and inspected capabilities

| Component | Verified identity |
| --- | --- |
| Momus checkout | `4bbcd16312774109ca2c147989a032c4401ed627`, PR #40 merge |
| Jeeves checkout | `6151619c14fcffb2406830f09fd4f09fdd22200e`, clean at inspection |
| PR #40 initial / remediation / base | `7a6b4690e1802a50bd2b29e7da3eb2073eb14fa4` / `216c860c81429776182f1020d3db7cad4b7346de` / `d64edff1b47982a408ffca4a551d4d83cdc06740` |
| Released weights | `PostHog/jeeves@8622b7d1652a9dcb8629486b84dce9e8d690c5cd`, public/ungated, verified via HF API |

The model identity and small metadata files were fetched from the primary Hugging Face endpoints, not inferred from README compatibility claims. [Pinned export metadata][release-export] records Qwen3.5-9B, bf16, `markers-v3-plainchains`, pointer dimension 256, CISPO step 402 and temperature approximately 1.859. [The release file inventory][release-api] contains five model shards, `head.pt`, tokenizer/config/export files and block-4/block-8 drafter artifacts. It contains no `lora.safetensors`, optimizer state or adapter-training `state.json`. The saved training configuration includes fields different from the current trainer; it is lineage metadata, not a config that can safely be passed wholesale to today's `Config`.

Licenses are distinct: [Jeeves source code](https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/LICENSE) is MIT; released weight metadata declares Apache-2.0 and its [pinned LICENSE](https://huggingface.co/PostHog/jeeves/blob/8622b7d1652a9dcb8629486b84dce9e8d690c5cd/LICENSE) has the Apache 2.0 header. Preserve notices and modification/model lineage in derivative exports, and verify base-model and every training-source license before admission. Access to weights does not confer permission to reuse private/customer review data.

### Inference API and Python SDK

- [API source][api] implements structured `state`, a question-ID map and `noul`, `choice`, `score` questions. Momus's nested criteria descriptions are accepted. Choice insertion order determines option positions; preserve that order. API defaults are `think=true`, `max_think=2560`, `nothink_threshold=null`, `return_reasoning=false`. Unknown option/question fields and invalid option types are rejected. Zero thinking budget is legal. The server does not impose a separate maximum on `max_think`; the engine clips to available sequence space.
- [Response construction][api] returns `answers`, `usage.input_tokens`, `usage.output_tokens`, `usage.reasoning_tokens` and `latency_ms`. With `return_reasoning=true`, each question gets `{thought, closed, tokens, text}`. `tokens` counts the generated chain, including its closing token; decoded text removes the `</think>` token. A complete closing marker means generation closed, not that the claim is correct. The engine can still emit a decision for an unclosed chain. No-think/threshold-skipped reasoning is not an explanation failure by itself; it means no generated rationale is available. [Engine implementation][engine]
- The [HTTP server][serve] serializes engine calls behind one lock, synchronizes the accelerator, has no implemented authentication check, and echoes the requested `model` string rather than resolving a verified immutable checkpoint identifier. An arbitrary supplied model name is therefore **not** proof of weights used. Do not bind it to a public interface; deployment needs a separate authenticated boundary.
- The [SDK][sdk] subclasses `typesafe_sdk` using `httpx2`, defaults to `http://127.0.0.1:8009`, a local key, and 120 seconds. `Reasoning` is frozen and strict for types, but has no non-negative token or nonempty text constraint. Its additional request options and per-question reasoning map are available in Python, not in Momus's Rust client. The SDK's whole transport stack was not executable here; only its extracted `Reasoning` Pydantic class was exercised.
- [Encoder sanitization][loader] neutralizes `<|...|>` control markers, but preserves `</think>` and ordinary instructions embedded in code. This is not a prompt-injection defense. API probability rounding and confidence formulas are representation behavior, not evidence of Momus-specific calibration.

### Momus decision and explanation path

The [Rust client][client] sends only state/questions/model; it does not request reasoning options. Serde ignores Jeeves's reasoning, latency and reasoning-token fields. Timeout defaults to 60 seconds per attempt, with up to three retries after the initial request and bounded exponential backoff; this is not a 60-second whole-call deadline. Request states are redacted before addressing/caching/transmission. Questions are treated as owned policy and are not redacted. [Redaction source][redact]

Live successful responses are deserialized and returned even if `valid_answers` rejects them; that validation currently gates caching. Missing answer accessors fail, but an out-of-range noul value can reach callers. Choice labels also need membership checking against supplied criteria. A future reasoning adapter must explicitly validate the full response before consumption, not assume cache validation protects live responses.

[Finding judgments][judgments] select a mechanism, location, severity and skeptical second-pass decision from bounded context. [Explanation enrichment][explain] fills `title`/`why` from mechanism vocabulary, then chooses fix/test strategies. It does not produce a case-specific causal explanation. PR #40's two final compatibility comments both said essentially “Existing callers observe changed behavior,” without differentiating intentional safeguards from defects. [Git advisory][git-advisory], [auxiliary advisory][aux-advisory]

The [result cache][cache] addresses endpoint/model/questions/redacted state, and persists model/answers only. It has no reasoning-option dimension. Jeeves's echoed model names undermine alias resolution and can masquerade as pinned identity if the caller supplies a version-looking name. Adding reasoning/options without revisiting identity, cache keys and storage would be unsafe. Raw reasoning must not be casually added to the current cache: the present assumption that responses are nonsensitive would no longer hold.

## Bounded tests and actual review examples

Commands run from Momus, with all shell invocations prefixed by `rtk`:

```sh
rtk proxy python3 docs/research/jeeves_probe.py --jeeves /Users/bluby/repos/jeeves
rtk cargo test --test jeeves_research -- --nocapture
rtk cargo test --test git unreadable -- --nocapture
rtk cargo test --lib strict_js_resolution_preserves_dotted_module_names
rtk cargo test --lib cfg_attr
rtk cargo test --test cli dependency_only_review_runs_local_triage_without_api
```

| Locally tested behavior | Result / interpretation |
| --- | --- |
| Actual Python API/format functions; proposed guard; provenance | 12 unittest methods passed. Seven candidate cases round-trip through the training format and parse as inference requests with structured criteria. This tests compatibility, not model selections. |
| Actual Rust client over local mocked HTTP | One integration test passed, 12 requests: seven reasoning variants, one missing-answer response and four timeout attempts. Normal/missing/malformed/unclosed/contradictory/invented/secret-bearing reasoning is ignored; decision remains 0.9. Reasoning options are absent on the wire; reasoning tokens and latency disappear on serialization. |
| Timeout and secrets | One-second per-attempt timeout made exactly four attempts and failed; synthetic AWS token was absent from every recorded outbound state. The response-secret variant is discarded today, not safely sanitized for future publication. |
| Missing/invalid answers | Missing noul accessor errors; typed response/accessor accepts 1.5. No claim that malformed answer values are safe. |
| Proposed explanation gate | Rejects missing, bad-shaped, empty, oversized, unclosed/no-think traces, negative/boolean token counts, missing causal fields, structured status mismatch and citation IDs outside supplied evidence. This is an offline prototype only. |
| Explicit semantic limitation | A contradictory/injected free-text rationale with an otherwise valid structured candidate passes mechanical checks. Tests intentionally demonstrate this limitation; validators cannot prove entailment or faithfulness. |
| SDK / injection checks | Extracted real SDK class rejects string booleans but accepts negative tokens/empty text. Real marker sanitizer leaves ordinary injection instructions and think delimiters intact. Neither is a full SDK/engine test. |
| Existing behavioral controls | Two unreadable-Git-evidence tests, one exact dotted-module test, two cfg_attr tests and one dependency-only CLI test passed. The new wire test also checks direct auxiliary inputs fail before workflow discovery/API calls. |

The local HTTP probes ran successfully in this environment; Veans OAuth and credential-backed tracker reads required sandbox escalation. No live model service was started. Historical defect labels below were source-traced; the initial historical binary was not executed. Current fixed controls were executed. Test counts are machinery checks, not a precision/recall denominator.

[jeeves-candidates.json](jeeves-candidates.json) contains seven **agent-annotated candidates pending an independent reviewer**, with immutable revision/path/line excerpts, full source-blob SHA-256, provenance, proposed explanations, and a family-level `prompt-development-only` split. Source hashes and excerpts are rechecked by the probe. Bot comments only identify possible cases. They are not accepted training labels.

| Case | Candidate disposition | Trigger → contract → consequence / uncertainty |
| --- | --- | --- |
| Silent auxiliary omission, initial PR #40 | Defect | Direct caller supplies `Some(auxiliary)`; the workflow destructures it as `_`. Requested analysis must be consumed or explicitly rejected. A successful source-only report can omit requested auxiliary analysis. Existing caller prevalence is unknown. [Initial workflow][old-workflow] |
| Explicit auxiliary ownership guard | Intentional compatibility repair | Supplied inputs now error. CLI takes inputs, binds source identity and attaches them afterward. The field did not exist on the PR base. No demonstrated obligation to preserve the intermediate omission. [Guard][new-workflow], [CLI][new-cli], [author disposition][aux-disposition] |
| Source-only default | Correct at this boundary | `auxiliary=None` bypasses the new guard; this says nothing about the rest of the pipeline. [Default and guard][new-workflow] |
| Exact UTF-8 handling | Intentional hardening | Invalid bytes cannot safely establish exact paths/text/citation coordinates. Primary evidence errors; unreadable auxiliary base becomes an explicit unknown while readable files survive. Non-UTF-8 compatibility remains a limitation. [Implementation][new-git], [disposition][git-disposition] |
| Dotted JS/TS module stem, initial code | Defect | `./user.service` loses `.service` under unconditional extension stripping, potentially selecting `user.ts`. Exact unique resolution is violated. [Original code][old-imports] |
| Dotted module repair | Correct control | Strip only recognized JS/TS extensions and retain exact stem matching. Runtime/dynamic imports remain outside the static contract. [Fixed resolver and regression][new-imports] |
| Conditional interface without configuration | Insufficient evidence | `cfg` or removing `cfg_attr` can hide declarations. Without applicable build evidence, a removed-API claim must abstain. [Conditional controls][docs-drift] |

An illustrative reviewer-facing explanation for the first case is: “When a direct caller supplies auxiliary inputs, `run_review` discards them during option destructuring. Requested analysis must be consumed or rejected, so a successful report can omit the requested checks. Evidence: initial workflow option and destructuring spans. Downstream caller prevalence is unknown.” This prose is an authored candidate, not Jeeves output.

## Concrete opt-in integration proposal (untested)

1. **Separate explanation enrichment from decision/approval.** Introduce an optional `Finding.explanation` sidecar plus status/rejection reason. Keep existing mechanism `title`/`why` as fallback; never change finding probability, severity, action, fingerprint, suppression or approval eligibility based on explanation text. Enrich at most five surviving findings per review, after refinement, with concurrency one. Local research mode first; public comments require accepted source review of candidates until #54 supplies product evidence.
2. **Pin the serving artifact, then request bounded reasoning.** Extend the Rust request with optional `{think, max_think, nothink_threshold, return_reasoning}` and typed response reasoning/usage/latency. Initial research profile: `think=true`, `max_think=256`, no threshold shortcut, reasoning returned only on explanation calls. Give enrichment a 15-second whole-call deadline, no automatic retry, and a separate five-call budget. Failed/unclosed/missing/no-think output keeps fallback text and records unavailable status; it does not suppress the underlying finding. An upstream server that continues work after client cancellation must also be measured/bounded.
3. **Use an evidence bundle and a concise output contract.** Provide only redacted base/head excerpts, exact blob/revision identities, mapped 1-based spans, supplied contract/intent evidence and existing finding context. Assign opaque evidence IDs locally. Proposed candidate shape: `{status: defect|clean|intentional|insufficient, trigger, contract, consequence, evidence_ids[], uncertainty}`; each clause at most 600 characters, public rendered explanation at most 120 words. Every assertion needs supporting evidence, not merely one citation somewhere in the paragraph. Source-only historical anchors remain historical; do not invent current lines. Actual API reasoning text has no enforced JSON schema: requesting this shape is a prompt experiment. Non-JSON output falls back. A sidecar generator/structured endpoint would require new implementation, not an existing SDK feature.
4. **Validate and preserve uncertainty.** Enforce expected question IDs/type/label membership, finite ranges and reasoning shape/size before use. Resolve citation IDs only to supplied revision/blob/spans; compare supplied source text locally and reject stale/unknown anchors. Quote correspondence does not establish causality. A reviewer checks that trigger, contract, intent and consequence follow from evidence and that prose doesn't contradict decisions. Unknown intent/configuration/callers must remain uncertain. Free-text trace agreement is not proof of causal faithfulness; raw chain text must never itself override policy or execute instructions.
5. **Protect telemetry and storage.** Record immutable weight/tokenizer/head/drafter digests, source version, precision, all thinking options, schema/prompt version, input/output/reasoning tokens, total latency, deadline/fallback count and citation rejection reasons. Add these dimensions to explanation cache identity; keep it separate from decision cache. Server must report a loaded artifact identity and reject unsupported model aliases rather than echoing them. Disable explanation persistence initially. Redact input *and output*, including remote error text, diagnostic logs and candidate training exports; use inert publication escaping and omit raw reasoning. If redaction removes necessary evidence, preserve an uncertainty statement or abstain. Existing redaction covers outbound state only and is not a complete sensitive-data classifier.

A lightweight first integration can present the bounded rationale privately next to deterministic evidence/contract clauses. A larger summarizer can draft case-specific prose, but adds a second model and validation surface. Prefer evidence-bound templates/structured candidates over publishing unconstrained traces. Adoption needs blind reviewer comparisons on untouched #54 cases; no such comparison happened here.

## Momus-specific post-training plan

### Data and reviewer ownership

Build a small development pilot of 32 accepted questions from at least eight review families, balanced across defect/correct/intentional/insufficient outcomes; keep fixed pairs and all siblings in the same split. Add 16 family-disjoint development-validation questions that never become training examples. These are adaptation-development data, not the #54 product holdout. The entire PR #40 family is now exposed to research/prompt development and must not appear in the held-out product denominator. The current seven cases alone cannot support balanced adaptation or validation.

For each candidate require an independent named reviewer to accept/revise the disposition and concise rationale, cite exact source/contract/intent, record a reproducer where feasible, and record dissent/unknowns. Bot labels and model scores cannot auto-accept examples. Store repository/revision/base-head identity, source and excerpt hashes, language/dimension, evidence IDs, original comment URL, reuse permission/license, redaction policy/version, reviewer identity/time and split/group lineage. Preserve clean code, hardening controls, deliberate compatibility changes and incomplete evidence instead of only collecting accepted positives. Extend beyond PR #40 into actual Rust, TS/JS and Python reviews with permission and contracts available.

Sanitize source, comments, rationale and metadata before export. Replace synthetic/real credentials, private paths, identities, hostnames and customer information with stable typed placeholders; preserve line structure and equality relationships. Keep originals in a restricted provenance store, not this research corpus. Exclude cases whose meaning is destroyed by sanitization. Deduplicate at PR/repository/patch family and semantic-template level, not only text hash; freeze a split manifest and explicitly exclude every #54 held-out family before generating prompts or chains. Corpus admission remains reviewer-controlled.

The existing [data format][format] is JSONL: `{state, questions: {qid: {type, instructions, criteria, label, src, target?}}, _meta}`. Choice labels are exact keys; noul labels are 0/1, score labels index the rubric. `target` can represent reviewer uncertainty over choices, but should not encode bot probabilities as truth. `label` and provenance belong in the training record, not inference questions (API rejects extra question fields). The candidate file is an inspectable JSON array; convert admitted records to `train.jsonl`/`dev.jsonl` only after review. The loader expands one record into questions and drops overlength examples; report exact admitted/dropped counts.

### Objectives and checkpoint initialization

- **Decision adaptation is supported in source, untested locally.** [Trainer][trainer] uses LoRA r=16/alpha=32 on attention/linear-attention/MLP projections, plus pointer-head cross entropy; frozen base and LM head. Half of stock SFT examples get self-generated cached chains. [Loader][loader] does not read a reviewer rationale field and [SFT loop][trainer] has no rationale-token CE. Appending `explanation` to a question silently loses it during data-format parsing. Thus stock SFT is not explanation-format training.
- **For explanation adaptation**, add an explicit accepted concise-rationale field and teacher-forced token mask through `</think>`, with prompt/option/padding labels masked out. Jointly optimize pointer CE plus masked rationale CE (initial weight 1:1; log each separately). The [model already offers token-logprob and LM-loss primitives][model]; using them correctly in this trainer is new work. Do not use raw model traces as gold rationale. Disable automatic chain generation in the pilot and use only reviewed concise summaries. Rebuild chain caches keyed by dataset/source/model/tokenizer hashes and prompt version; current cache names/IDs do not establish those identities.
- **Preferred lineage:** use the pinned released fused bf16 model as frozen base, inject a fresh zero-delta LoRA, load the released `head.pt` and exact tokenizer. Add a weights-only initialization path distinct from adapter `--init` and optimizer `--resume`. `Predictor` currently otherwise initializes a new random head; `Checkpoint.read/load_weights` expects `state.json`/`meta.json`, `lora.safetensors`, `head.pt`. A fused export is not this layout. [`Predictor`][predictor], [`Checkpoint`][checkpoint], [`LoRA`][lora]
- **Alternative:** obtain the original adapter checkpoint, matching original base-model revision/tokenizer and metadata from the publisher. Then use the existing `--init` path. No such artifact was present in the released file inventory. `--resume` also requires `opt.pt`; final inference checkpoints need not have it. Do not silently start from Qwen with a random pointer head and call that Jeeves adaptation.
- **Packaging alternative for decision-only SFT:** a small preparation utility could load the pinned fused base, inject/save a fresh zero-delta adapter, copy the released head, and write compatible seed `state.json`. Existing `--model <pinned-fused-directory> --init <seed-checkpoint>` could then initialize through the current checkpoint layout without a new trainer flag. This utility and its zero-delta equivalence test do not exist here; it would still not add explanation-token supervision.
- **Round-trip gates before any pilot:** zero-delta initialization reproduces pinned released logits in bf16; head shape/temperature and all tokenizer markers match; one optimizer step changes only LoRA/head; accepted rationale masking is correct; saved/reloaded adapter predictions agree; export fuses the adapter once and bundles head/tokenizer with hashes. Train resets head temperature to 1, so released temperature 1.859 cannot be assumed to remain calibrated. The [exporter][export] records base_model/source_checkpoint but needs extra immutable digest lineage.
- **Drafter after adaptation:** do not assume the released drafter remains compatible merely because shapes match. Validate plain autoregressive decisions/rationales first; then verify speculative output equivalence and throughput. Serving currently requires a drafter. A plain serving path or re-distillation/equivalence validation is a separate prerequisite. No drafter training is authorized in this bounded investigation.

### Hardware and bounded costs

**Inference and training support differ.** [Engine source][engine] selects an accelerator, implements MPS and CUDA inference, bf16 and eligible FP8 paths. The source README estimates 21 GB bf16 weights plus 28 GB default caches and recommends at least 48 GB Apple Silicon memory/smaller caches. Those figures are publisher estimates, not local measurements. Lower-cache FP8 might work on a smaller machine, but was not established here.

The inspected local machine is arm64 with 25,769,803,776 bytes (24 GiB) installed memory. The default Python lacks Torch, Transformers, safetensors, typesafe_sdk and httpx2; Jeeves has no `.venv`/`runs`, and inspected HF cache contains only a Whisper model. Installing dependencies/weights is not a small ready-to-run compatibility check here. No GPU timing, peak memory or inference outputs were collected.

Training defaults to CUDA in `Predictor`; distributed setup uses NCCL, trainer uses fused AdamW/CUDA streams, and rollout generation uses CUDA graphs. There is no demonstrated MPS training CLI path. Existing FP8 inference quantization is not QLoRA training support. [Training source][trainer], [distributed implementation][distributed]

Analytical memory floor, **not measured peak VRAM**: the released tensor index reports 17,907,606,528 bytes (16.68 GiB) of bf16 base weights. With the inspected 32-layer configuration and r=16 targets, projection dimensions imply 43,278,336 LoRA parameters and 2,097,664 head parameters. FP32 parameters + gradients + two Adam moments use about 0.68 GiB, excluding adapter casts, activations, workspaces, logits, CUDA graphs and the drafter. The 248,320-token vocabulary makes naive explanation-token logits especially expensive; use masked/chunked loss. Multi-GPU data parallelism replicates the base; it is not memory sharding. These estimates cannot certify that a 24/48 GB device fits.

Proposed pilot resource: **one Linux CUDA H100 80 GB**, gradient checkpointing, batch 1, max sequence 2048, no compile/no chain generation/no reasoning evaluation initially. Run a 10-step smoke test, then at most one epoch over 32 accepted training questions, followed by the separate 16-question development validation. Cap total reservation at two hours, including setup/export; abort and retain diagnostics at the cap or first OOM. Verify dependencies/kernels, supported CUDA/PyTorch versions, peak allocated/reserved memory and wall-time before increasing length/batch. No cloud instance was provisioned.

For budget planning only, [Lambda's primary pricing page](https://lambda.ai/instances) listed single H100 PCIe 80 GB at $3.29/hour and SXM 80 GB at $4.29/hour at inspection. A two-hour reservation is $6.58–$8.58 before tax/storage/other charges; set a $12 compute ceiling and verify live availability/rate before provisioning. This is an expense cap, not a prediction that training finishes in two hours or proof of convergence. Another provider needs a fresh quote. Full dataset training, eight-GPU jobs and drafter distillation are outside this budget.

### CISPO later

Current CISPO samples multiple reasoning chains, rewards pointer probability on the labeled answer with a length penalty, and combines policy gradient with rollout/anchor decision CE. It does not directly reward source citation entailment, supported intent, truthful uncertainty or concise explanation quality; closure is logged rather than a complete grounding guarantee. Optimizing it could strengthen a confidently wrong explanation if labels are noisy. [Reward implementation][trainer]

Defer CISPO until the supervised pilot has reviewer-accepted labels, working checkpoint/export gates and a family-disjoint validation slice. A later experiment needs externally checked evidence/contract/consequence rewards, penalties for invented references and unsupported assertions, and controls against reward hacking. Estimate rollout costs from measured pilot throughput before requesting a new compute budget. No CISPO run or effectiveness claim is made here.

## Narrow follow-ups and remaining requirements

1. [#55 — Add opt-in Jeeves reasoning adapter and immutable serving identity](https://kanban.luby.us/tasks/1329): typed options/envelope, live response validation, immutable server artifact identity, separate cache/telemetry, whole-call deadline and output redaction. Accept only if all failure variants preserve existing review/approval decisions and no raw rationale enters comments/cache/logs. Reuse the bounded probes here.
2. [#56 — Review and admit Momus adaptation development examples](https://kanban.luby.us/tasks/1330): accept/revise the seven candidates, collect family-disjoint Rust/TS/Python cases to the 32/16 pilot inventory, record permissions/sanitization and reserve #54 holdout families. Acceptance is reviewer signatures and reproducible source/provenance, not bot agreement.
3. [#57 — Verify Jeeves fused-head initialization and rationale supervision](https://kanban.luby.us/tasks/1331): weights-only fused-head loader or seed packaging, masked rationale supervision, zero-delta/one-step/save-reload/export checks, and plain-versus-drafter compatibility. Only then schedule the capped single-GPU pilot. Missing resources today are weights/dependencies, CUDA training hardware, admitted labels and those loader/loss gates.

These follow-ups are implementation/data work, not evidence of product readiness. #53's research recommendation can be reviewed independently of completing them; #54 remains untouched. A future go decision requires observed source-grounded model outputs and reviewer comparisons on untouched product cases.

[api]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/inference/api.py
[engine]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/inference/engine.py
[serve]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/inference/serve.py
[sdk]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/sdk/jeeves_sdk/__init__.py
[format]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/prep/format.py
[loader]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/loader/dataloader.py
[trainer]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/trainer.py
[predictor]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/predictor.py
[checkpoint]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/checkpoint.py
[export]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/export.py
[lora]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/model/lora.py
[model]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/model/model.py
[distributed]: https://github.com/brianluby/jeeves/blob/6151619c14fcffb2406830f09fd4f09fdd22200e/distributed.py
[release-api]: https://huggingface.co/api/models/PostHog/jeeves/revision/8622b7d1652a9dcb8629486b84dce9e8d690c5cd
[release-export]: https://huggingface.co/PostHog/jeeves/blob/8622b7d1652a9dcb8629486b84dce9e8d690c5cd/export.json
[client]: https://github.com/brianluby/momus-review/blob/4bbcd16312774109ca2c147989a032c4401ed627/src/review/typesafe.rs
[redact]: https://github.com/brianluby/momus-review/blob/4bbcd16312774109ca2c147989a032c4401ed627/src/domain/redact.rs
[cache]: https://github.com/brianluby/momus-review/blob/4bbcd16312774109ca2c147989a032c4401ed627/src/adapters/cache.rs
[explain]: https://github.com/brianluby/momus-review/blob/4bbcd16312774109ca2c147989a032c4401ed627/src/review/explain.rs
[judgments]: https://github.com/brianluby/momus-review/blob/4bbcd16312774109ca2c147989a032c4401ed627/src/review/judgments.rs
[old-workflow]: https://github.com/brianluby/momus-review/blob/7a6b4690e1802a50bd2b29e7da3eb2073eb14fa4/src/review/workflow.rs#L180-L198
[new-workflow]: https://github.com/brianluby/momus-review/blob/216c860c81429776182f1020d3db7cad4b7346de/src/review/workflow.rs#L130-L198
[new-cli]: https://github.com/brianluby/momus-review/blob/216c860c81429776182f1020d3db7cad4b7346de/src/cli/mod.rs#L808-L840
[new-git]: https://github.com/brianluby/momus-review/blob/216c860c81429776182f1020d3db7cad4b7346de/src/adapters/git.rs
[old-imports]: https://github.com/brianluby/momus-review/blob/7a6b4690e1802a50bd2b29e7da3eb2073eb14fa4/src/adapters/imports.rs#L327-L358
[new-imports]: https://github.com/brianluby/momus-review/blob/216c860c81429776182f1020d3db7cad4b7346de/src/adapters/imports.rs
[docs-drift]: https://github.com/brianluby/momus-review/blob/216c860c81429776182f1020d3db7cad4b7346de/src/review/docs_drift.rs#L1208-L1266
[git-advisory]: https://github.com/brianluby/momus-review/pull/40#discussion_r4150748005
[aux-advisory]: https://github.com/brianluby/momus-review/pull/40#discussion_r4150748013
[git-disposition]: https://github.com/brianluby/momus-review/pull/40#discussion_r4150758234
[aux-disposition]: https://github.com/brianluby/momus-review/pull/40#discussion_r4150758365
