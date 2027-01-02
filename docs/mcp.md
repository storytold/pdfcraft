# MCP conventions

An MCP client starts `pdfcraft-cli mcp [--root DIR] [--compact] [--automation-read-root DIR] [--automation-write-root DIR] [--headless] [--when-closed launch|headless|error]`
itself, as the command in its configuration; nothing starts it on its own. The server uses JSON
lines on stdin/stdout, opens no port of its own, and stops on EOF. `--root` confines all reads and
writes of the document tools, including commands invoked through the common tools. The window
tools (`ui_*`, `control_call`) act in the open window under its own settings
([Agents in the open window](#agents-in-the-open-window)). Logs stay
on stderr. There are two
setups: plain `pdfcraft-cli mcp` also reaches the open PdfCraft window while agents may use it
([In the open window](#in-the-open-window)), and `pdfcraft-cli mcp --headless` always works without
a window, in the folders the command is given ([Without a window](#without-a-window)).

Supply `--root` at most once, followed by a nonempty directory path. Missing operands,
repeated roots and another long option in place of the directory are refused before any
script is read or server is started. Prefix a directory name beginning with `--` with `./`.

## Install

From the root of a PdfCraft checkout, with Rust 1.95+ and a native linker installed
(see [development](development.md) for build and environment notes):

```sh
cargo install --path apps/pdfcraft-cli --locked
# Check it by its path, which works whether or not that directory is on PATH:
"${CARGO_HOME:-$HOME/.cargo}/bin/pdfcraft-cli" --help
"${CARGO_HOME:-$HOME/.cargo}/bin/pdfcraft-cli" mcp --help
```

In PowerShell on Windows:

```powershell
$bin = if ($env:CARGO_HOME) { "$env:CARGO_HOME\bin" } else { "$env:USERPROFILE\.cargo\bin" }
& "$bin\pdfcraft-cli.exe" --help
& "$bin\pdfcraft-cli.exe" mcp --help
```

The default features include MCP; do not pass `--no-default-features` for this use.
Cargo installs a binary, not a symlink into `target/`, so it survives `cargo clean`.
Re-run the install command after updating the checkout.
By default the executable goes in `$CARGO_HOME/bin` (`~/.cargo/bin` when unset), or
`%USERPROFILE%\.cargo\bin` on Windows. If you set `--root`, `CARGO_INSTALL_ROOT`, or
Cargo's `install.root`, use that installation root's `bin` directory instead, in the checks
above and in the client's configuration.

Linux `.deb` and `.rpm` packages already install `/usr/bin/pdfcraft-cli`; those users
can skip the source install. The [downloads list](../README.md#downloads) also includes
standalone Linux CLI tarballs and a macOS CLI zip; a release build's `pdfcraft-cli` works
the same from wherever you unpack it. Installing does not start or register a server:
MCP remains opt-in and uses stdio only.

## Register

Give the MCP client the **absolute path** of the installed executable (for example
`/home/me/.cargo/bin/pdfcraft-cli`, or `C:\Users\me\.cargo\bin\pdfcraft-cli.exe` on Windows),
so the client finds it whatever its `PATH` is. Use a real path, not a literal `~` or `$HOME`
expression, and not a symlink into `target/release`: cleaning the build directory breaks it.
Restart the client after changing its configuration. The client starts the command below
itself and decides how long it runs: one per conversation, or one for as long as the client runs,
shared by its conversations, so documents a session opened can stay open from one conversation to
the next.

### In the open window

1. Turn on agents in PdfCraft: in *Preferences › AI Integrations*, check *Let AI agents use
   this window* (off by default) and keep *Allow Agent Control* on. *Control Port* picks the
   port; 0 is any free port. With the suite's `AI-MCP` flag on (`ArtCraft/flags.toml` or
   `CRAFT_FLAGS`), that page has no such setting: turn on *Let AI agents use Craft apps* in the
   ArtCraft Launcher's *Settings › AI agents* instead.
   [Agents in the open window](#agents-in-the-open-window) says how the window publishes itself
   and which folders agents may use.
2. Register plain `pdfcraft-cli mcp` by its absolute path, with no port, token or folders:

   ```json
   {"mcpServers":{"pdfcraft":{"command":"/home/me/.cargo/bin/pdfcraft-cli","args":["mcp"]}}}
   ```

The command finds the open window by itself, through the `agent-connection.json` file the window
publishes in its settings folder. It checks consent as it routes requests. Without window consent, the normal entry requires
explicit automation folders for a scoped session; it does not fall back to wider access.
Older settings that contain only a Control Port do not grant consent.
After enabling consent, restart the MCP client, especially if its session started with explicit roots.
Save needed work before restarting: a restart ends the old process and discards its unsaved edits.
With consent enabled, a common `--root` remains an additional document boundary: document paths
must also be inside the read or write folder from Preferences. It does not replace those folders
or turn off window tools. Explicit automation read/write roots still replace them as a pair.
[Without a window](#without-a-window) gives a standalone session folders.

### Without a window

For servers, CI and agents that should never touch an open window, add `--headless` and the
folders the agent may read from and write to. Both must be existing folders, given as absolute
paths (give the same folder twice for both):

```json
{"mcpServers":{"pdfcraft":{"command":"/home/me/.cargo/bin/pdfcraft-cli",
  "args":["mcp","--headless","--automation-read-root","/work/project","--automation-write-root","/work/project/out"]}}}
```

The same entry as a command line, as the client runs it:

```sh
/home/me/.cargo/bin/pdfcraft-cli mcp --headless --automation-read-root /work/project --automation-write-root /work/project/out
```

[Confining file access](#confining-file-access) lists what the two folders cover.

If a client reports `ENOENT` or "Executable not found", check the path in its configuration
(`ls -l /home/me/.cargo/bin/pdfcraft-cli`; PowerShell: `Get-Item C:\Users\me\.cargo\bin\pdfcraft-cli.exe`).
A source build alone does not install the CLI; run the install command above.

## Confining file access

```sh
pdfcraft-cli mcp --automation-read-root /work/project --automation-write-root /work/project/out
```

```json
{"mcpServers": {"pdfcraft": {"command": "pdfcraft-cli",
  "args": ["mcp", "--automation-read-root", "/work/project", "--automation-write-root", "/work/project/out"]}}}
```

The two flags (VectorCraft, PhotoCraft and the other Craft apps take the same ones, so one client
config works across the suite) keep the agent to the folders you give it:

- Every file a tool reads must lie inside the **read root**: `doc_open`, `page_insert_file`,
  `page_replace`, `doc_combine` and `doc_create_multiple` inputs, `doc_create` images, stamp,
  picture, attachment, signature and form-image files, `doc_watermark` and `doc_background` files,
  `doc_import_data`, `form_merge_data`, the files `action_run` and `ocr_recognize_files` process,
  digital ID, graphic and certificate files for signing and `sign_trust`, `text_font_import`, and
  the folders `text_font_files` searches. Without `directories`, `text_font_files` searches the read
  root instead of the installed fonts.
- Every file a tool writes must lie inside the **write root**: `doc_save` (also saving in place),
  `page_extract`, `doc_combine`, `doc_create_multiple`, `doc_split`, `doc_reduce`, `doc_optimize`,
  `doc_print` to a file, the `doc_export_*` tools, `image_save`, `measure_export`,
  `comments_summarize`, the accessibility report and review record, `doc_compare_report`,
  `form_merge_data`, the output folders of `action_run` and `ocr_recognize_files`, `sign_id_create`
  and `sign_document`.
- Read and write access are separate. Give the same folder twice for both. A root left out grants
  none of its access: with only `--automation-read-root`, nothing can be written to disk, though
  tools that give their result back instead of a path still do. Without either flag, normal entry refuses an unscoped session when consent is unavailable.
  Explicit `--headless` retains its existing standalone behavior; supply roots to confine it.
- A path is made absolute against the server's working directory, then its links are followed: a file
  (or folder) link that leads out of a root is outside it. For a file that doesn't exist yet, its
  nearest existing folder's links are followed and the rest must be plain names, so `..` below a
  folder that doesn't exist is refused, as is a link that leads nowhere (writing through it would
  create its target). The result is compared with the root by whole folder names: `/work2/x` is not
  inside `/work`. On Windows case is ignored, device names (`CON`, `NUL`, `COM1`...) are refused,
  and a path on another network share or in a device namespace than the root's (`\\host\share`,
  `\\?\UNC\...`, `\\.\...`) is refused by name, before it is resolved, so the host is never
  contacted. A root on a share accepts the paths on that share.
- A refused path is an ordinary tool error the agent can read and correct, for example
  `automation path rejected: outside the write root /work/project/out: /etc/x.pdf` or
  `automation filesystem access is not granted: write authority is absent: /work/project/out/x.pdf`.
  Tools that handle several files report a refused one in its own entry.
- The roots must be existing folders; a missing one stops the server with an error. Each flag is
  given once (`--flag <dir>` or `--flag=<dir>`).
- `--root DIR` still works and can be combined with these flags. Both then apply: a path must be
  inside `--root` and inside the matching automation root.

The document tools always run in `pdfcraft-cli mcp`'s own session, so the roots cover every
document an agent opens with them. Window operations such as `ui.open` use the window's
agent folders ([Agents in the open window](#agents-in-the-open-window)). Giving an agent live
window control also lets it use the dialogs available in that window.

What the roots do not cover: tools that take no path still read and change the open documents, and
`text_extract` and the other inspection tools return their content. Keychain and Windows
certificate-store identities for `sign_document` are not files and are not checked. Sending a job
to a printer is not a file write. Every path a tool reads or writes goes through
`Automation::resolve`, and a unit test keeps the tool modules from touching the file system
without it.

A path is checked, then opened: another program that swaps a link in between can still win that
race, so the roots keep an agent to the files it was given rather than guarding against other
software on the computer.

## Agents in the open window

*Preferences › AI Integrations › Let AI agents use this window* lets agents into the open window
(off by default; *Allow Agent Control* off still keeps them out). With the suite's `AI-MCP` flag on
(`ArtCraft/flags.toml` or `CRAFT_FLAGS`), the ArtCraft Launcher's *Settings › AI agents* switch
(*Let AI agents use Craft apps*) decides instead, and the page has no setting of its own; *Allow
Agent Control* still vetoes it but is not on the page then: if it was saved off, turn the flag off and
restart PdfCraft, tick *Allow Agent Control* in Preferences, then turn the flag back on and restart
PdfCraft again (the window reads the flag when it starts). The agent
folders and the closed-app choice stay on the page in both cases. Only the person changes these
settings: a click or key an agent sends can't tick it, a change made by an agent's request is
refused, and while PdfCraft runs with `--control` the settings can't be changed. PdfCraft writes
no client configuration of its own; you register plain `pdfcraft-cli mcp`
([In the open window](#in-the-open-window)).

- **The window.** While agents may use PdfCraft, the window serves its control channel to agents
  on `127.0.0.1` and publishes where in its settings folder: `agent-connection.json` (port, process
  id, the token file's path) and the token file `agent-control.token` (made once, owner-only on
  Unix). The port is the *Control Port* setting (0: any free port); a port that is taken is tried
  again every 5 seconds. Turning agents off stops the server and removes the file, without a
  restart. A run with `--control` keeps its own channel instead, and a
  nightly lets no agents in.
- **The agent folders.** Agents open files from the *read folder* and save to the *write folder*
  of the agent settings (`agents.json` in the settings folder); an empty one is
  `Documents/ArtCraft/Agents/PdfCraft`, made when first used. The document tools and guarded
  window operations such as `ui.open` check their file paths against those folders. Agents cannot
  open or answer file dialogs, including Save As, export-folder choices and replacement questions.
  Use the document tools for agent file work. The person can open and answer their own dialogs
  normally, and only the person using the window can change the agent settings.
- **Plain `pdfcraft-cli mcp`** reads the connection file on every call, so the client's
  configuration holds no port and no token, and the app may start, quit or change port while the
  client stays connected. It checks that the published process is still running and makes the
  window prove it holds the token before it sends anything derived from it (the challenge
  handshake); a file a crashed run left is ignored and removed on the next start.
  - `ui_state`, `ui_inspect`, `ui_screenshot`, `ui_open`, `ui_command` and `control_call` (any
    `ui.*` method, such as `ui.click`, `ui.key` or `ui.quit`) drive the open window. Pickers shown in the
    window are person-only for confined agents. For agent file operations, use the document tools within the configured folders.
  - The document tools don't reach the window's tabs yet: while the window is open they run in the
    command's own session, held to the agent folders, and `ui_open` shows a saved result in the
    window.
  - That session lasts as long as the command, as it always did: its open documents, unsaved
    edits and undo history stay when the app opens or quits and when the person changes the agent
    folders. Only the folders it may open from and save to follow: every later open or save is
    checked against the folders in force then.
  - `agent_folders` tells the agent which folders it may use (`read_folder`, `write_folder`, and
    `confined`).
  - With the app closed, the closed-app choice decides (`--when-closed` overrides it; the default
    is launch): **launch** starts PdfCraft and waits for it, **headless** works without a window in the agent folders, and
    **error** says to open PdfCraft.
  - The command's own `--automation-read-root` and `--automation-write-root` replace the agent
    folders as a pair, as given: a root left out grants none of its access, rather than falling
    back to Preferences. If the command's folders differ from the window's, its window tools are
    off and the document tools still work. With the same
    folders, each window request carries them (`agents.call`), and the window runs it only if
    they are still its agent folders when it gets there.
  - While agents may not use PdfCraft, normal `mcp` refuses document operations unless the command
    supplies `--root DIR` or automation read/write roots. Merely setting folders in Preferences
    does not grant consent. Enable Let AI agents use this window and Allow Agent Control
    (with AI-MCP, use the launcher switch), then restart the MCP client; or restart with explicit
    roots for a scoped document session. Explicit `--headless` keeps standalone behavior; supply
    roots to confine it.
  - Withdrawing consent also prevents saving documents in an existing session without explicit
    command scope. Unsaved edits remain in memory but are lost if the MCP client exits. Save
    needed work before withdrawing consent or ending the session.

## Tools

| Tool | Arguments |
|---|---|
| `command_list` | `doc?`, `filter?`, `enabled_only?`; returns `{commands: [...]}` with mapped tool schemas |
| `command_run` | `id`, `params?` (the mapped task tool's arguments, including `doc` when required) |
| `command_batch` | `steps: [{id, params?}]`, `stop_on_error?` (default true) |
| `doc_inspect` | `doc?`; one document's info or `{documents: [...]}` for the session |
| `render_preview` | `doc?`, `page?` (1-based, default 1), `max_side?` (1–4096, default 1024) |

All existing task tools remain available. Compact mode lists these five tools alongside its
existing core set and `tool_search` / `tool_call`. There are no legacy-name aliases. The full
[automation guide](../crates/automation/README.md) describes the tools, resources, coordinate
system, root confinement, and errors.

```text
command_run   {"id":"file.open","params":{"path":"input.pdf"}}
              → {"doc":1,...}
command_list  {"doc":1,"filter":"rotate"}
command_run   {"id":"page.rotate","params":{"doc":1,"degrees":90}}
render_preview {"doc":1,"page":1,"max_side":512}
```

### Attachments and associated files

`attachment_add` attaches a file to the document. With `relationship` (`Source`, `Data`,
`Alternative`, `Supplement`, `FormData`, `Schema` or `Unspecified`) the file is also an associated
file of the document (ISO 32000-2 §14.13): one file specification, named by the attachment list
and by the catalog's `/AF`. `mime` sets the media type; an associated file always gets one
(`application/octet-stream` when none is known). Calls without the two arguments work as before.

```text
attachment_add    {"doc":1,"path":"invoice.xml","relationship":"Alternative","mime":"application/xml"}
                  → {"name":"invoice.xml","associated_with":"document","relationship":"Alternative","pdf_version":"1.7","note":"...","document":{...}}
attachment_delete {"doc":1,"name":"invoice.xml"}
                  → {...,"remaining_associations":[{"owner":"page","page":2}],"warnings":["..."]}
```

- The PDF version is never changed. `pdf_version` is the one the document declares (the later of
  its header and the catalog's `/Version`); below 2.0 the association is written all the same and
  `note` says so.
- `attachment_delete` removes the attachment and the document's association with it. When
  another attachment name leads to the same file specification, the association stays until the
  last of those names is deleted. `remaining_associations` lists what still names the file
  (`attachment`, `document`, `page`, `annotation`, `object` or `trailer`); while it is not empty
  the file stays in the document. It is left out when nothing does.
  `remaining_associations_checked: false` means that could not be worked out: the document could
  not be searched, or the file is still in it and nothing that names it was found.
- Not supported: a page, an annotation or another object as the owner; `EncryptedPayload` and
  relationship names of your own; changing the relationship of a file already attached; listing
  the associated files (`doc_info` lists the attachment like any other, without its relationship).

Every tool has a title and the four MCP annotation hints. Unknown top-level argument keys return
JSON-RPC `-32602`; command parameter keys that do not belong to the mapped task tool are ignored
with warnings. Task failures and escaped tool panics return `isError: true`, and the server keeps
serving. A failed batch includes per-step errors and is marked `isError: true`.

Exports complete synchronously. A call's `progressToken` and cancellation notifications are
harmlessly ignored; the server does not provide background export progress or cancellation.

## Resources and protocol versions

`pdfcraft://document` returns the session's document information (as `doc_inspect` without
arguments), including an empty `documents` array before any PDF is opened. `pdfcraft://commands`
returns the command catalog (as `command_list`). Existing per-document info, text and page-image
resources and their templates are preserved.

Unknown top-level argument keys are refused with JSON-RPC `-32602` (invalid params) instead of
being ignored, so a misspelled argument is reported rather than silently dropped. Clients that
sent extra keys before get an error now.
