# Search by meaning

Status: experimental, desktop only. Revision history: 2026-12-15 first version; 2026-12-16 Search files sidebar.

The **Search files** tab (after E-Sign in the mode bar; also Edit ▸ Search open files…) opens a sidebar with
one field and the list of open PDFs. Typing filters the list by file name; click a file to show it. **Enter**
searches inside every open file by meaning: the passages closest to the question, best first and grouped by
file, with a one- or two-sentence answer above them written from the best three, citing file and page. Clicking
a result opens its document there, with that document's results highlighted and the clicked one current.
Changing the text in the field goes back to the file list.

## How it works
- The desktop app asks a model on this computer, through [Ollama](https://ollama.com), for a vector per
  passage (a paragraph, split after 600 characters) and one for the question, then ranks by cosine
  similarity (`crates/ui-egui/src/meaning.rs`). Results scoring below 85% of the best are left out.
- Only `127.0.0.1` is contacted: no document text leaves the machine.
- The answer comes from a second local model (`EXPLAIN_MODEL`) that reads only those passages. Both
  models stay loaded for 30 minutes after use; loading them again can take a couple of minutes.
- A worker thread reads each document's page text from its bytes, so tabs never shown are searched too.
  What it indexed is kept until the document changes or closes; later searches only embed the question.
- The app never installs, starts or downloads a model. Without Ollama the sidebar says so. The web build only
  filters the files by name.

## Setup (macOS)
```bash
brew install ollama
brew services start ollama
ollama pull embeddinggemma
ollama pull gemma4:e4b
```

The model names are `MODEL` and `EXPLAIN_MODEL` in `apps/pdfcraft/src/meaning.rs`.

## Limits
- The first 2,000 pages of a document are searched; the sidebar says when a document was cut.
- 200 passages per page at most; each is cut at 2,000 characters before it goes to the model.
- Scanned pages need OCR first (no text, nothing to rank).
- Not yet in the automation interface (`pdfcraft-cli`): the models are supplied by the desktop app.
  The client belongs in craft-libs' `craft-ai` once it can request embeddings.
