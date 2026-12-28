# RAG Evaluation

Lekton provides two CLI tools for measuring retrieval quality in the RAG pipeline:

| Binary | When to use it |
|--------|----------------|
| `rag-eval` | Evaluate one configuration against an already populated Qdrant collection. Fast, no ingest. |
| `rag-bench` | Compare multiple configurations in one run. For each config, it starts from a clean Qdrant collection (and Meilisearch index, with hybrid search), ingests all documents, runs the queries, and writes individual plus comparative reports. |

This guide focuses on `rag-bench`, because it is the right tool for deciding how to tune the system. Use `rag-eval` for targeted debugging of a live configuration.

---

## 1. How Evaluation Works

Each query goes through the retrieval of a chat turn, and is scored at three stages:

- **pre-rerank**: the candidates from the vector store, and from RRF fusion with Meilisearch when hybrid search is enabled.
- **post-rerank**: the passages selected for the answer, after the cross-encoder pass when a reranker is configured.
- **context**: the passages as the model reads them, expanded to whole sections when `expand_to_parent = true` and cut to the prompt budget. Only this stage shows the effect of `expand_to_parent`. Reports also give its size in characters, because longer passages are more likely to contain a fragment and also cost more tokens.

Three metrics are calculated for each stage:

| Metric | Range | Meaning |
|--------|-------|---------|
| **Recall@k** | `[0, 1]` | Fraction of expected documents/fragments found in the first `k` results. If you expect 2 slugs and retrieve only 1, recall is 0.5. |
| **MRR** (Mean Reciprocal Rank) | `[0, 1]` | `1 / position of the first relevant result`. Rewards relevant results near the top. |
| **nDCG@k** | `[0, 1]` | Normalized Discounted Cumulative Gain. Rewards meeting more expectations and meeting them earlier. |

All metrics are fractions from 0 to 1. A score of 1.0 is the maximum.

**Ground truth.** Each evaluation query declares what it expects. A chunk is considered relevant when at least one of these conditions is true:

- its page slug, or the key of the attachment it comes from, is listed in `expected_doc_slugs`;
- the chunk `point_id` is listed in `expected_chunk_ids` (rarely recommended, because ids change on every reindex);
- the chunk `chunk_text` contains at least one `expected_text_fragments` value using case-insensitive substring matching.

**What nDCG counts.** Each expected slug, chunk id and text fragment is one expectation. A result gains one point for each expectation it is the first to meet, discounted by its rank. The total is divided by the best one possible: the retrieved chunks in their best order, then one more result for each expectation missed. So 1.0 means that no other order would do better: one chunk that meets both the slug and the fragment at rank 1, or two expected documents at ranks 1 and 2. Further chunks of a document already found gain nothing. nDCG values from reports made before this definition are not comparable.

Text fragments are especially useful when you need to verify retrieval of the right paragraph, not just the right document.

**Questions without an answer.** A query marked `unanswerable` is left out of the three metrics. Reports give the *false positive rate* instead: the share of these queries that still returned some passage. Today it is always 1.0, because the pipeline has no relevance threshold.

**Raw scores.** For each result, the JSON report has the vector similarity (`score`), the rank fusion score (`fusion_score`) and the reranker's score (`rerank_score`). They have different scales, so compare each one only with itself.

**Profiles.** `--profile chat` (default) evaluates a chat turn, with the LLM steps that the config enables. `--profile mcp` evaluates the MCP tool `search_documents` with its default parameters: no LLM steps and 5 results. It leaves out the queries with a history, because an agent writes complete questions.

---

## 2. Quick Start

### Prerequisites

- A reachable Qdrant instance (default `http://localhost:6334`).
- An OpenAI-compatible embedding service (Ollama, vLLM, OpenAI, etc.).
- Optional: Meilisearch for hybrid search tests; a Jina/Infinity-compatible reranker.
- `libpdfium`, to read the PDF attachments. Use the release pinned in the `Dockerfile`; an older system copy can fail to load.

The development `docker compose` stack already starts Qdrant and Meilisearch. `docker compose up -d infinity` adds the reranker used by `hybrid-reranker.toml`. Without it, run the other configs with `--only`.

### Directory Layout

```text
eval/
|-- configs/                   # One self-contained TOML config per variant
|   |-- baseline.toml
|   |-- smaller-chunks.toml
|   |-- larger-chunks.toml
|   |-- hybrid-rrf.toml
|   |-- hybrid-multilingual.toml   # The one CI runs
|   |-- hybrid-reranker.toml
|   `-- expand-to-parent.toml
|-- docs/                      # Markdown documents ingested for the benchmark
|   |-- api-reference.md
|   |-- architecture.md
|   `-- ...
|-- attachments/               # Files linked by those documents (PDF, .txt or .md)
|-- baseline/                  # Averages that CI compares with
|-- queries.jsonl              # Query set with expected results
`-- reports/                   # Generated by rag-bench (gitignored)
    |-- baseline.json
    |-- hybrid-rrf.json
    `-- comparative.md
```

### Run the Benchmark

```sh
cargo run --bin rag-bench --features rag-tools --no-default-features -- --bench-dir eval
```

Primary stdout output, one row per config:

```text
baseline             post R@10=0.917  MRR=0.875  nDCG=0.901   context R@10=0.917  MRR=0.875  nDCG=0.901
hybrid-rrf           post R@10=0.958  MRR=0.917  nDCG=0.940   context R@10=0.958  MRR=0.917  nDCG=0.940
```

Detailed outputs:

- `eval/reports/<name>.json` for each config, including retrieved chunks, scores, and per-query metrics.
- `eval/reports/comparative.md` with aggregate tables and per-query detail.

### Useful Flags

| Flag | Default | When to use it |
|------|---------|----------------|
| `--bench-dir DIR` | `eval` | Keep multiple benchmark suites, for example `eval-prod` or `eval-internal`. |
| `--queries FILE` | `<bench-dir>/queries.jsonl` | Reuse the same config set with a different query corpus. |
| `--top-k N` | `10` | Stress the pipeline with fewer (`-k 3`) or more (`-k 20`) results. |
| `--profile chat\|mcp` | `chat` | Evaluate the MCP search tool in place of a chat turn. |
| `--baseline DIR` | none | Fail when an average is lower than in the reports of an earlier run. |
| `--only NAME[,NAME]` | all configs | Re-run only a subset after changing one config. |
| `--keep-collections` | `false` | Inspect the Qdrant collections and Meilisearch indexes manually after the run. |

---

## 3. File Formats

### TOML Configs

Each file in `configs/` is self-contained: it includes all parameters required for one run and does not inherit from the server configuration. This prevents accidental drift between the evaluation environment and the current runtime config.

Required fields:

```toml
name                 = "baseline"            # short id used in filenames and collection names
description          = "..."                 # free text included in the comparative report

qdrant_url           = "http://localhost:6334"
embedding_url        = "http://localhost:11434/v1"
embedding_model      = "nomic-embed-text"
embedding_dimensions = 768
chunk_size_tokens    = 256
chunk_overlap_tokens = 64
```

Optional fields:

```toml
qdrant_collection     = "lekton_bench_xyz"   # default: lekton_bench_<name>
embedding_api_key     = ""
embedding_headers     = { x_producer = "lekton-bench" }
embedding_document_prefix = ""               # e.g. "search_document: "
embedding_query_prefix    = ""               # e.g. "search_query: "

expand_to_parent      = false
hybrid_search_enabled = false                # requires meilisearch_url
meilisearch_url       = ""
meilisearch_api_key   = ""

reranker_url          = ""                   # empty means reranker disabled
reranker_model        = ""
reranker_api_key      = ""
reranker_headers      = {}

# Optional LLM steps
[analyzer]
model = "llama3.2:1b"
url   = "http://localhost:11434/v1"

[hyde]
model = "llama3.2:1b"
url   = "http://localhost:11434/v1"

# Completes the questions that have a history
[rewriter]
model = "llama3.2:1b"
url   = "http://localhost:11434/v1"
```

**Validation.** The benchmark rejects configs with `chunk_size_tokens = 0`, `chunk_overlap_tokens >= chunk_size_tokens`, `hybrid_search_enabled = true` without `meilisearch_url`, and similar invalid combinations. See `BenchConfig::validate` for the full list.

### Documents

All `.md` files in `docs/` are ingested. The slug is the filename without extension (`getting-started.md` becomes `getting-started`). The title comes from the first `# H1`; when no H1 exists, the slug is used with hyphens replaced by spaces.

A page is public and published unless it says otherwise in TOML between two `+++` lines at the start. All fields are optional:

```toml
+++
access_level = "internal"
is_draft     = false
tags         = ["runbook"]
source_id    = "platform-docs"
release      = "2.4.0"
+++
```

### Attachments

Every file in `attachments/` is indexed page by page, as an uploaded PDF or text file. At least one page must link it, for example `[datasheet](../attachments/datasheet.pdf)`. It takes the access levels of the published pages that link it, as in production. Scanned PDF pages without text are not supported.

### Queries (`queries.jsonl`)

One JSON object per line. Empty lines and lines starting with `#` are ignored.

```jsonc
{
  "id": "Q01",                                      // optional: default Q001, Q002, ...
  "query": "How do I push docs from CI?",           // required
  "expected_doc_slugs": ["getting-started"],        // at least one of these three lists
  "expected_chunk_ids": [],                         // discouraged; ids change on reindex
  "expected_text_fragments": ["service_token"],     // case-insensitive substring match

  "access_levels": ["internal"],                    // optional: ask as a reader with these levels, plus the
                                                    // ones everybody has; without it, as an administrator
  "can_read_draft": false,                          // optional: whether that reader sees drafts
  "history": [                                      // optional: the conversation before the question
    {"role": "user", "content": "..."},
    {"role": "assistant", "content": "..."}
  ],
  "unanswerable": false                             // optional: no page this reader can see has the answer
}
```

At least one `expected_*` field must contain values, or the query must be `unanswerable`. Otherwise the benchmark rejects it: empty expectations would produce invalid metrics. It also rejects unknown fields.

`rag-bench` checks every result against the access levels of its page and stops if a reader gets something they cannot see.

Questions with a `history` are complete only after the query rewriter. Without a `[rewriter]` in the config they are searched as they are written, as chat does.

**How many records do I need?** A representative set of 30-50 queries is a reasonable minimum for a useful Recall@k / MRR / nDCG signal. Below 10 records, differences are usually dominated by noise.

---

## 4. Best Practices

### Build a Useful Evaluation Set

1. **Mix query types.** Include lookups (`Which endpoint does X?`), explanations (`How does X work?`), and cross-document questions (`Compare X and Y`).
2. **Write realistic user language.** Do not simply paraphrase document titles; embeddings will usually find those anyway. Use the wording your users would actually type.
3. **Use one paragraph-level expectation per query** when you need to guarantee the right paragraph was retrieved. Add a distinctive, low-ambiguity string to `expected_text_fragments`.
4. **Update the set when documents are renamed.** Slugs are the matching key: renaming `security-rbac` to `auth-and-rbac` will make every query expecting the old slug fail.
5. **Avoid `expected_chunk_ids`.** They survive only until the next reindex. Use them for chunking stability checks, not long-lived ground truth.

### Compare Configurations

- **Always compare against the baseline.** The useful question is not "is this config good?", but "is this config better than the baseline?".
- **Read the three metrics together.** High recall with low MRR means the right documents are present but ranked too low; a reranker may help. Low nDCG with high MRR means the first result is right but the rest are noisy; try smaller chunks or reranking.
- **Compare pre-rerank vs post-rerank.** If `pre` and `post` are roughly equal, the reranker is not adding value. Common causes are the wrong model, too small a top-k, or an eval set that is too easy.
- **Compare post-rerank vs context.** With `expand_to_parent`, a gain in the context metrics comes with a larger context. Check the mean characters too.
- **Change one variable at a time.** If you change `chunk_size` and enable the reranker in the same config, you cannot attribute the delta. Benchmarks are cheaper than ambiguous results.

---

## 5. Starting Points by Corpus Type

These are practical starting points, not universal truths. Confirm them with a benchmark on your own query set.

### Short, Atomic Technical Docs

Examples: READMEs, runbooks, FAQs.

- `chunk_size_tokens = 128-256`, `chunk_overlap_tokens = 32-64`
- `expand_to_parent = false`, because the documents are already small
- Hybrid search is strongly recommended: these corpora often contain acronyms, environment variables, error codes, and CLI flags that embeddings blur.
- Reranking is useful mainly when you have more than 10 very similar documents.

### Long Architecture Documents

Examples: design docs, ADRs, RFCs.

- `chunk_size_tokens = 384-512`, `chunk_overlap_tokens = 96-128`
- `expand_to_parent = true`, because the LLM often needs the whole section, not just one paragraph.
- HyDE can help when queries are abstract compared with the source text.

### API Reference / OpenAPI Prose

Examples: endpoint descriptions, parameters, examples.

- `chunk_size_tokens = 256`, `chunk_overlap_tokens = 64`
- Hybrid search is strongly recommended: endpoint and field names are exact strings that full-text search often finds better than embeddings.
- Reranking has high ROI because short endpoint descriptions can look very similar to each other.

### Long Tutorials / How-To Guides

Examples: sequential steps and troubleshooting guides.

- `chunk_size_tokens = 512`, `chunk_overlap_tokens = 128`
- `expand_to_parent = true` when tutorials have clear sections such as `## Step 1` and `## Step 2`.
- The query analyzer can help when queries span multiple steps (`how do I do X after Y?`), and hybrid search when questions and pages are in different languages.

### Mixed Knowledge Bases

Examples: team pages, decision records, post-mortems.

- `chunk_size_tokens = 256`, `chunk_overlap_tokens = 64`
- Hybrid search is recommended for people, project, and service names.
- Access levels matter: give pages their real levels and ask some questions as a limited reader, or the benchmark will not reflect the real user experience.

---

## 6. Common Recipes

### Evaluate Whether to Add a Reranker

Create two configs that differ only by `reranker_url`:

```toml
# without-reranker.toml: name = "without-reranker", reranker_url = ""
# with-reranker.toml:    name = "with-reranker", reranker_url = "http://..."
```

Run `cargo run --bin rag-bench ...`. Compare the **post-rerank** columns. If the nDCG delta is below 2 percentage points, the reranker probably does not justify the latency and cost for that corpus.

### Find the Best Chunk Size

Create 4 configs with `chunk_size_tokens` in `{128, 256, 384, 512}` and `chunk_overlap_tokens = chunk_size / 4`. Run the benchmark. The nDCG vs chunk size curve shows the best starting point. Expect this to depend heavily on the average document length.

### Change Embedding Model

Create two configs that differ only by `embedding_model` and `embedding_dimensions`. Each config uses its own collection, derived from `name`, so there is no contamination between runs. Use the same query set for the comparison.

### Check the Written Answers

`rag-eval` can also write the answer to each question, with the prompt and the model of the chat, and have a second model check it:

```sh
cargo run --bin rag-eval --features rag-tools --no-default-features -- \
    --queries eval/queries.jsonl --judge-model <model> --json-output answers.json
```

The judge runs on the provider of the chat model and sees the same documents. Choose a more capable model than the one that answers. Each question costs a chat turn and a call to the judge, so try a few questions first. For costs in credits, set the prices of both models under `[usage.pricing]`.

| Result | Meaning |
|---|---|
| Answered, in part, wrongly declined | What happens to the questions that have an answer in the documentation |
| Rightly declined | Share of the questions without an answer where the chat says so |
| Supported statements (`faithfulness`) | Share of the facts in the answers that the documents say |
| Citations (`cited`, `citation_precision`) | Share of the facts with a `[n]`, and share of those `[n]` that support the fact |
| First text, whole answer | Median and 95th percentile of the time from the question, retrieval included |
| Credits | Average cost of a chat turn, and total cost of the judge |

The JSON report has each answer, the numbered documents it cites and the verdict on every statement. Read some of them before you trust the averages: the judge is a model too. It does not know the right answer, so an answer that is faithful to the wrong page passes. The retrieval metrics of the same question show that.

### Test Only New Queries

Keep `eval/queries.jsonl` as the historical set and create `eval/queries-new.jsonl` for new cases. Then run:

```sh
cargo run --bin rag-bench --features rag-tools --no-default-features -- \
    --bench-dir eval --queries eval/queries-new.jsonl --only baseline
```

---

## 7. The Public Suite and the CI Check

`eval/` has 81 questions in English and Italian over 27 invented pages and 3 invented attachments: exact identifiers, questions in one language about a page in the other, more than one source, follow-ups, readers with limited access, drafts, and 12 questions without an answer.

**This repository is public.** Never add real internal documents or real questions to `eval/`, not even rewritten ones. For those, keep a directory with the same layout outside the repository and pass it with `--bench-dir`. If the documents are already indexed on a server, a query file is enough: `rag-eval --queries <file>` with the configuration of that server.

The workflow `rag-regression.yml` runs the config `hybrid-multilingual` with `--top-k 3` on the changes that can affect retrieval. It fails when an average falls by more than 0.01 from `eval/baseline/hybrid-multilingual.json`, about one question that no longer finds its page. The report is in the summary of the run.

When a change moves the numbers for a good reason, or when you change the suite, write the baseline again and commit it with the change:

```sh
cargo run --bin rag-bench --features rag-tools --no-default-features -- --only hybrid-multilingual --top-k 3
jq 'del(.queries)' eval/reports/hybrid-multilingual.json > eval/baseline/hybrid-multilingual.json
```

To compare before and after something else, such as a reindex, keep the reports directory of the first run and pass it with `--baseline` to the second, with the same profile and top-k.

The suite is small. With a good embedding model, almost every answer is among the first 10 results, so differences show only at the first ranks, which is why CI looks at 3. It is there to catch regressions. Choose models and parameters on your own documents and questions.

---

## 8. Current Limits

- **`rag-bench` and CI measure retrieval only.** The quality of the written answers needs paid model calls: see [Check the Written Answers](#check-the-written-answers).
- **Manual evaluation set.** There is no automatic query generation from documents. For large corpora, tools such as [RAGAS](https://github.com/explodinggradients/ragas) can complement this workflow.
- **Determinism depends on the backend.** Embeddings are deterministic, but if your embedding backend is behind a load balancer with slightly different model instances, results can fluctuate. Run the benchmark twice if numbers look suspicious.

---

## 9. Code References

- Retrieval pipeline: `src/rag/retrieval.rs` (`RetrievalEngine`), with the query steps and the model's context in `src/rag/chat.rs` (`ChatService::retrieve_only`, `build_context`)
- Document splitter: `src/rag/splitter.rs`
- Scoring types and logic: `src/rag/eval.rs`
- Check of the written answers: `src/rag/eval_answer.rs`
- Pages and attachments of a suite: `src/rag/eval_corpus.rs`
- `rag-eval` binary: `src/bin/rag_eval.rs`
- `rag-bench` binary: `src/bin/rag_bench.rs`

### Candidate and final-context budgets

`rag.retrieval_candidate_limit` (default 50, maximum 100) controls the unique
merged pool before reranking. `rag.context_chunk_limit` (default 10, positive and
no greater than the candidate budget) controls the final context and error
fallback. Both settings also work in `rag-bench` TOML. `pre_rerank` contains the
candidate pool; `post_rerank` contains the passages of the final context. For comparable pre/post
metrics, use `--top-k` at or below the final-context limit, or increase that limit.
Both evaluation CLIs warn when the requested cutoff exceeds the context budget.
When reranking is disabled or skipped in thrifty mode, `pre_rerank` is the whole
fused pool of the smaller fetches (`context_chunk_limit` per query, or three times
it with hybrid search), still bounded by `retrieval_candidate_limit`, and only
`post_rerank` is final sized, so the per-document cap still has candidates to use.

Chunks with identical plain text, ignoring whitespace, markup and link targets
(a page and its `.md` copy attached elsewhere, or duplicate documents) are collapsed to the best-ranked copy
before the candidate cutoff. The reranker orders the whole pool; the final context
then keeps that order but caps each document (or attachment) at
`max(2, ceil(context_chunk_limit / 3))` chunks, giving free slots back to capped
documents only when no other candidate is left.

Hybrid retrieval searches Meilisearch with the keywords the query analyzer
extracts from the question. Without the analyzer it uses the original standalone
question. Lexical-only documents
contribute relevance-ranked Qdrant passages under the same visibility filters.
Vector and lexical rankings have equal branch-level RRF weight before candidate
capping; passages with the same RRF score are ordered by vector similarity. Fan-out is at most five query variants, eight lexical documents and three
passages per document. HyDE changes embedding inputs only. Meilisearch discovery
matches document metadata and full bodies (one entry per document); scoped
passage selection is semantic. See [retrieval behavior](google-reranking.md#limits-and-fallback).
