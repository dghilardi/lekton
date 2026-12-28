# Configure retrieval and chat

Use retrieval-augmented generation (RAG) when a reader has a question and needs an answer grounded in accessible passages. You need a Qdrant collection, an embedding model and a generation endpoint for chat.

## Connect the models

For a local trial, start Qdrant on its gRPC port and an OpenAI-compatible provider on the same host as the server. The example assumes Ollama already serves `nomic-embed-text` and `phi3:mini`. Pull those models first. Verify the embedding dimension matches the model.

```dotenv
LKN__FEATURES__RAG=true
LKN__RAG__QDRANT_URL=http://localhost:6334
LKN__RAG__QDRANT_COLLECTION=lekton
LKN__RAG__EMBEDDING_URL=http://localhost:11434/v1
LKN__RAG__EMBEDDING_MODEL=nomic-embed-text
LKN__RAG__EMBEDDING_DIMENSIONS=768
LKN__RAG__LLM__URL=http://localhost:11434/v1
LKN__RAG__LLM__MODEL=phi3:mini
```

For hosted endpoints, inject `LKN__RAG__EMBEDDING_API_KEY` and `LKN__RAG__LLM__API_KEY` where required. Check which source text leaves your network. To use Vertex AI, configure the embedding project and location separately from the [generation endpoint](../operations.md#vertex-ai-chat-endpoints). Shared generation settings live under `rag.llm`. Override a specific step under `rag.chat`, `rag.analyzer`, `rag.hyde` or `rag.rewriter`.

## Verify the first answer

Restart Lekton, open the RAG admin settings and reindex existing pages. Wait for completion. Sign in as a developer with access to the payment guide. Ask how long the example retains a key. Open the source and verify the cited sentence. Repeat with the public account. Treat an unsupported answer as a test failure.

Use a new collection and reindex when changing embedding models. Matching dimensions alone do not make vectors from different models comparable.

## Tune one step at a time

- Enable `rag.hybrid_search_enabled` with [full-text search](search.md) to combine exact and semantic retrieval.
- Increase `rag.retrieval_candidate_limit` to consider more passages before selection. Keep `rag.context_chunk_limit` at or below it. The upper bound is 100.
- Add a compatible reranker URL or [Google Ranking](../google-reranking.md). Compare the same queries before and after the change.
- Use `features.attachment_indexing` for attachment retrieval and `rag.vlm` to transcribe image-heavy pages when appropriate. Both processing cost and data exposure can increase.

Run the [evaluation suite](../rag-evaluation.md) before changing production defaults. Track [usage and costs](usage.md) during the trial.
