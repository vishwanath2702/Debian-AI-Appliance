# Pragna web search and document retrieval — technical playbook

Status: implementation reference; fresh ISO deployment and physical validation pending.
Baseline: Loom master af475be472d4ba24284f35fc34b19351f30296df.
Source contract: Open WebUI v0.13.5-slim, pinned image archive from Step 0049c.

## First-creation defaults

These are environment defaults, not forced database settings. Persistent
configuration stays enabled. Existing application records and explicit model
or request overrides retain precedence. No existing container is recreated
or reconfigured solely to impose these defaults.

| Setting | Default |
| --- | --- |
| Ollama API | Enabled; trusted local endpoint |
| OpenAI API | Disabled initially; not a network security boundary |
| Default model parameters | {"function_calling":"legacy"} |
| Default chat model | None imposed; user selects a model manually |
| Built-in tools | Opt-in policy; disabled by default |
| Web search | Enabled when SearXNG feature is enabled |
| Search engine | SearXNG |
| SearXNG query URL | `http://daia-searxng:8080/search?q=<query>&format=json` |
| Web search result count | 5 |
| Bypass web loader | true (snippet-only retrieval) |
| Bypass web embedding/retrieval | false |
| Search query generation | false when embedding or SearXNG feature is enabled |
| Retrieval query generation | false with document embeddings |
| Content extraction | Tika when enabled; `http://daia-tika:9998` |
| Embedding engine/model | Ollama / nomic-embed-text:latest when enabled |
| Embedding batch/concurrency | 16 / 2; async enabled |
| Hybrid retrieval | Enabled; BM25 weight 0.5 |
| Top K / reranker Top K | 6 / 10 |
| Relevance threshold | 0 |
| Chunk size/overlap | 1024 / 100 |
| Full-text threshold | 50000 |
| Full context / bypass embedding and retrieval | false / false |
| Title, follow-up, tag generation | Disabled with embeddings |

Legacy mode is inherited through global model parameters when not explicitly
overridden. A web-search feature flag alone is not evidence of a completed
search. The legacy path must retrieve evidence and show sources.

## Date and evidence prompt

The following was validated as a selected-model prompt on Pragna. Preserve
it as a per-model option, not a forced default, and do not select any model
automatically.

```text
Current date: {{CURRENT_DATE}}.
Current time: {{CURRENT_TIME}}.
Current weekday: {{CURRENT_WEEKDAY}}.
Use the supplied date for time-sensitive questions.
Use retrieved evidence when available.
Do not invent facts or citations. State uncertainty when evidence is insufficient.
```

Browser-provided variables take precedence when present; the API fallback
uses the server/container clock. Verify both paths and timezone behavior.
Do not set DEFAULT_SYSTEM_PROMPT or assume a global "system" value in
DEFAULT_MODEL_PARAMS reaches Ollama: the inspected dispatch path reads the
selected model's own system prompt and strips WebUI-specific request params.
A global date prompt requires separate implementation/verification if desired.

## Architecture and isolation

* Open WebUI listens on loopback port 3000. Ollama uses the trusted endpoint.
* The private RAG network remains internal. Only the registered SearXNG
  component uses its separate approved egress path.
* Document extraction uses Tika; embeddings are generated locally.
* Application storage: PostgreSQL database daia_webui. Vector storage:
  separate daia_rag database and credentials, pgvector, schema
  daia_openwebui.document_chunk. Do not substitute SQLite.
* Search sends query text to external search providers via SearXNG. Avoid
  including private document contents or credentials in web queries.
* No full-page web fetch, web security bypass, upstream engine change,
  network change, or external model provider is required by this change.
* Search-provider availability varies (CAPTCHA, throttling, relevance).
  Report actual evidence, results and citations; do not guarantee 5 hits.

## Verification checkpoints

On the previously installed Pragna laptop, Steps 0048kg/0048kh recorded
5/5 functional checks and 8/8 configuration-field checks, including Tika
extraction, local embeddings, vector storage/retrieval and separate
application storage. Those results describe that installation, not a future
ISO. Provider availability and date-sensitive answers require fresh testing.

After separate build approval, install a fresh ISO and validate:

1. Check image identity, registered container identities, network isolation,
   PostgreSQL application/vector separation, credentials access and service
   recovery after reboot.
2. Inspect effective persisted API, model, retrieval and web-search settings;
   verify new defaults without resetting existing user choices.
3. Choose an installed chat model manually. Confirm ordinary local chat,
   document extraction and actual embedding activity, then a document-only
   RAG question with verifiable source evidence.
4. Turn on Web Search for a new public-information question. Verify actual
   SearXNG retrieval and source citations, not just a feature flag. Compare
   with search off. Record provider errors instead of silently guessing.
5. Verify the selected-model date/evidence prompt with browser variables
   and separately the API fallback. Test overrides and persistence.
6. Record elapsed time, relevant evidence and PASS/FAIL; do not expose
   credentials or private text in diagnostics.

The end-user guide remains deferred until the fresh ISO is installed and
physically validated. No commit, push, service activation or ISO build is
authorized by this playbook.
