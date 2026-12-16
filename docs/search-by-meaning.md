# Search by meaning

Status: experimental, desktop only. Revision history: 2026-12-15 first version.

The **Search panel** (Edit ▸ Advanced Search) has a **Words | Meaning** switch when the app can reach a
search model. Meaning ranks the passages of **this document** or **all open documents** by how close they
are in meaning to the question, best first, grouped by file. A moment later a one- or two-sentence answer
written from the best three passages appears above the results, citing the page (and the file, when several
documents were searched). Clicking a result opens its document there, with that document's results
highlighted and the clicked one current.

## How it works
- The desktop app asks a model on this computer, through [Ollama](https://ollama.com), for a vector per
  passage (a paragraph, split after 600 characters) and one for the question, then ranks by cosine
  similarity (`crates/ui-egui/src/meaning.rs`). Results scoring below 85% of the best are left out.
- Only `127.0.0.1` is contacted: no document text leaves the machine.
- The answer comes from a second local model (`EXPLAIN_MODEL`) that reads only those passages. Both
  models stay loaded for 30 minutes after use; loading them again can take a couple of minutes.
- A worker thread reads each document's page text from its bytes, so tabs never shown are searched too.
  What it indexed is kept until the document changes or closes; later searches only embed the question.
- The app never installs, starts or downloads a model. Without Ollama the panel says so, and the search
  for words keeps working. The web build has no Meaning mode.

## Setup (macOS)
```bash
brew install ollama
brew services start ollama
ollama pull embeddinggemma
ollama pull gemma4:e4b
```

The model names are `MODEL` and `EXPLAIN_MODEL` in `apps/pdfcraft/src/meaning.rs`.

## Limits
- The first 2,000 pages of a document are searched; the panel says when a document was cut.
- 200 passages per page at most; each is cut at 2,000 characters before it goes to the model.
- Scanned pages need OCR first (no text, nothing to rank).
- Not yet in the automation interface (`pdfcraft-cli`): the models are supplied by the desktop app.
  The client belongs in craft-libs' `craft-ai` once it can request embeddings.
