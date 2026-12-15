# Adapter plan: the PDF branch against the RFC-0020 contracts

`#6622` is closed (ADR-0021 §3): RFC-0020 puts live collaboration in shared libraries and
leaves each app a model adapter of its own PR. The branch `feature/realtime-collaboration`
stays in `copoka/pdfcraft` as the source of that adapter, not as an open PR. This page is the
inventory the port starts from — what each module becomes, what the adapter must not lose, the
state of the contracts, and the first increment. Measured at `d375f0595`.

## What the branch holds

| module | lines | what it is under RFC-0020 |
|---|---|---|
| `crates/collab-proto` | 1 215 | Envelope, ids, versions, limits and the PDF op vocabulary (`annotation.*`, `field.set_value`, `page.*`, `outline.*`, `dest.*`, `page.label.*`, `page.link.*`). The envelope goes to the session contract; the PDF vocabulary stays app-side as the adapter's change kinds. |
| `crates/collab-pdf` | 7 085 | The server half of the model: an op becomes engine `Edit`s through `Session::apply`; copy tokens for undo, the PDF epoch, page bytes capped at 160 KiB. Becomes the adapter's `apply`/`diff`. |
| `crates/collab-annot` | 2 619 | Typed wire form of the annotation shapes the room shares; wire names are asserted stable. Stays app-side; its whole-string text fields are the `Texts` gap. |
| `crates/collab-outline`, `crates/collab-link` | 1 113 | Typed wire forms of outline items, destinations, page labels and links. Stay app-side. |
| `crates/collab-session` | 1 314 | Protocol driver plus a native and a browser transport. The driver goes to the contract client; the transports stay behind the session seam. |
| `crates/collab-hub` | 662 | Transport seam between a socket and the room. App-side glue; the contract does not need it. |
| `crates/collab-client` | 742 | Optimistic queue, version/epoch tracking, resync, per-user undo. Replaced by the contract's client state machine. |
| `crates/collab-client-pdf` | 5 111 | Every replica turns `Applied.op` into the same engine edit. Becomes the adapter's client projection. |
| `crates/collab-ws` | 4 917 | WebSocket, JWT, revoke; 3 044 of it is the end-to-end suite. The transport stays a backend; the suite becomes conformance cases. |
| `crates/collab-server` | 1 977 | One writer, one monotonic version, dedupe window, journal, lease, resync tail, role checks. Replaced by the session contract. |
| `apps/pdfcraft-collab-server` | 5 623 | The daemon: control plane, per-room store (`CURRENT`, `journal.jsonl`, `CABINET`), cabinet commit and publication queue. App-specific backend; stays. |
| `crates/ui-egui/src/collab.rs` | 2 765 | The Collaboration window: participants, presence, role label, commit. Presence moves to the shared control; the rest is app policy. |
| engine and canvas hooks | ≈1 449 | `apply_remote`, edit interception, selection/epoch in canvas. App-side, stays. |

`wc -l` includes inline tests and, for `collab-ws` and the daemon, the test files. The
collab-attributable tree is ≈36 600 lines; only the generic ordering/journal/presence/undo
half moves, the PDF mapping and the cabinet backend stay.

## The six surfaces it must meet

RFC-0020's invite and chat surfaces are not in this plan: the cabinet mints invites and owns
chat, and the editor stays a bare client (RFC-0020 surfaces 2–3). The six below are the ones
the PDF adapter itself must meet.

**1. Session.** The contract owes ordered submission, one relay per document, join reconciled
with the persistent counter, relay-issued replica identities and opaque frames (RFC-0020
constraints 1–5, landing order 2). The branch has the one-relay rule (`DocKey` is the cabinet
`fileId`, never a path), a replayable journal with the version in `CURRENT`, dedupe by `opId`,
a 120 s writing lease and `resync` from `last_version` (`collab-server/src/lib.rs:603-614`).
It does **not** have opaque scope locks: structural ops are serialized by the lease plus a
`base_version == head` check (`:421-443`). And its frames are typed, with the server reading
the payload — the opposite of constraint 4. Both are contract questions, not local fixes.

**2. Presence.** Ephemeral latest-wins per peer and kind, without edit permission, never in the
document (RFC-0020 surface 1). The branch has presence that is never journaled
(`collab-server/src/lib.rs:619-620`), with a client-side 30 s TTL
(`ui-egui/src/collab.rs:30`), but its own selection model: a geometric text range, per-line
quads, a caret and a field caret (`collab-proto/src/lib.rs:660-780`). The badge control merged
in `#160` (`craft_ui::presence::{Peer, PresenceBar}`) is usable today and takes a display name
plus a free-form `at` string — enough for "page 7". What has no shared model is the selection
itself: the only node-id selection is in `#128`'s `PresenceMsg`, which is not the contract. A
PDF text selection is geometry, so this is a contract gap (below), not something to paper over
with a second presence wire.

**3. Texts.** `Texts` is the boundary; a mature CRDT sits behind it, and `craft-crdt` (`#345`)
is conditional on the differential oracle (RFC-0020 surface 4 and landing order 3). PdfCraft
has no page-text path in a session on purpose: page content edits are not in the op table and
`session.apply` callers bypass collaboration (STATUS §7). What *is* text is the comment body
(`annotation.set_contents`) and a form-field value (`field.set_value`). Since increment 1.11 both
are edited as per-character `TextOp`s in `Body::Crdt` and merged by the engine; the whole string is
only what a replica writes. Those two properties are the whole `Texts` surface here.

**4. The PDF model.** The adapter maps the app's document into the contract's object model and
back. The branch already has this mapping in both directions (`collab-pdf`,
`collab-client-pdf`), applied to the real object graph through the engine, so unknown objects
survive. Two limits must survive the port: a structural op (insert, duplicate, replace, split,
combine) carries a whole page as bytes and bumps the epoch, so it is not a generic property
change and stays ordered and exclusive; and a page larger than `MAX_RESTORE_PAGE_BYTES`
(160 KiB) has no channel (RFC §16 blob gap) and must be refused, never truncated. Any edit the
projection cannot represent has to be refused at command entry, not diffed away.

**5. Commit and the cabinet.** The cabinet contract is ours (`INTEGRATION.md`): `commit` →
`committed {version, etag}`, a stale etag is `409`, the callback carries
`{fileId, bytes, sha256, version, expectedVersion}`, the idempotency key is
`fileId:version:sha256`, and the queue is rebuilt from `CURRENT` vs `CABINET` after a restart
(`apps/pdfcraft-collab-server/src/rooms.rs:590-618`). It is implemented and tested (four
integration files, 1 917 lines). Nothing in RFC-0020 changes it. The only shared piece is the
save answer — `craft_ui::cloud::Event::Saved` and `Fault::Conflict` at `#160` — which matters
only if the cabinet is later reached through `craft-cloud`; today the daemon's client is plain
`http://` with no redirects, chunking or TLS.

**6. Roles.** Server-enforced read-only, not only a UI gate. The branch takes the role from the
verified JWT, pins one role per person per room (`collab-server/src/lib.rs:365-397`), refuses a
viewer at command entry and in `submit`, and has four roles
(`Owner | Editor | Commenter | Viewer`, `collab-proto/src/lib.rs:226-248`). The contract's
`Access` is `Edit | View`. `Commenter` has no contract equivalent; the adapter should enforce
it in the schema (annotation-specific kinds only), not ask for a wire change.

## State of the contracts (2026-11-23)

- `craft-libs#160` (cloud contracts) **merged** 2026-11-17T18:36Z, merge commit `fd7232d7`
  (head `aa4647a7`, +9 166/31). `craft_cloud::Entry` carries `etag` and `writable`;
  `craft_ui::cloud::Event::Saved` answers a write with its entry or the `Fault` that refused
  it, and `Fault::Conflict` is the stale etag.
- The **live-session contracts PR** of RFC-0020 (session, presence, invite and conversation
  traits beside `craft-cloud`, with an in-process mock, degrade-to-absent tests and the text
  oracle) has **no open PR**. `#128` is the shared core in the same lineage, not that PR: head
  `9a6148e0`, open since 2026-10-14 (+4 440/27), with `DocSchema`/`HubAdapter`, a pure
  `server::Server` (accept with seq / refuse with fixes), `client::Client` and per-user undo,
  `presence::PresenceMsg`, RGA text in `value`, and no invite flows, no TTL scope locks and no
  `crdt.*` passthrough. Useful as the shape the contract will take; not a dependency yet.
- `craft-libs#345` (`craft-crdt`) open, head `cef9e963`. Under RFC-0020 it is an engine only if
  it passes the oracle; the `Texts` API is the dependency, not this crate.
- `craft-libs#716` (session messages in `craft-web-host`) open, fork head `7666e2b1`; rebased
  onto upstream `main` `e7919cc3a` as `9b34062ec8` (1 commit, +358/−3, the Debug impl now also
  covers `attach-pdf` and `fonts`) and green under the local gate. The branch's web build
  already pins the fork head (`apps/pdfcraft-web/Cargo.toml:32`) while the rest of the
  workspace pins `e2dc681a3`; that is an unmerged upstream revision already in the tree. Do
  not add another, and move it to the merge commit when `#716` lands.
- `craft-libs#2108` (host statuses for the title bar) open, fork head `ca8fb20cf5`; rebased as
  `37b654a0bc` (3 commits, +690/−0), green, not pushed.
- Neither branch can be pushed to `copoka/craft-libs` yet: the fork's `main` predates
  `.github/workflows/actions.lock`, so a branch carrying upstream `main`'s workflows is refused
  (`git push` with the write deploy key and `merge-upstream` both answer with the workflow-scope
  refusal; an API ref to that tree is `404`). Heads and patches wait for a workflow-scoped
  token or a default-branch sync; see `STATUS.md` 2026-12-08T20:45Z.
- The workspace pin `e2dc681a3` is an ancestor of `main` and 2 285 commits behind it.
  `fd7232d7` is merged, so the adapter can pin it without the ADR-0016 fork exception.

## First increment: the PDF projection (≤1 500 lines)

One branch from `origin/main` `b192e36ff`, app side, no wire, no room, no unmerged pin. It
lands the half of the adapter the contract will call, and which the branch already proves:

| piece | lines |
|---|---|
| `PdfSchema`: kinds, parents and property bounds for page, annotation, field, outline item, dest, page label and link | 300 |
| `PdfView`: projection of a session's document into the merge-class view (page and annotation nodes, field nodes, outline nodes, doc entries) | 450 |
| `PdfChange`: the merge-class mapping both ways (`annotation.*`, `field.set_value`), wire names asserted stable | 450 |
| `apply` glue through `Session::apply`; no envelope, no ids, no ordering | 100 |
| tests: the five ported convergence, presence, undo, page and commit cases, plus a viewer refusal and an unsupported edit refused before the document changes | 200 |

It deliberately names no trait: with the contracts PR unpublished, a local `DocSchema`-shaped
trait would be another protocol copy — what rule 16 forbids. A view/change model with no envelope,
no ids and no ordering is the app's document mapping, which RFC-0020 keeps local. When the
contract lands, increment 2 is `impl DocSchema`/`impl HubAdapter` over this module plus a pin
bump (≤300 lines, no behaviour change).

The tests are ported from the branch's cases rather than invented:
`three_clients_converge_and_a_late_joiner_catches_up`, `two_clients_share_a_typed_highlight`,
`two_clients_undo_a_deleted_comment_and_a_deleted_page`,
`two_clients_insert_and_duplicate_a_page_and_converge`,
`a_commit_over_the_wire_produces_a_readable_pdf` (`crates/collab-ws/tests/e2e.rs`). The
structural-versus-merge case is the branch's own refused reply to a deleted parent
(`two_clients_reply_with_a_status_and_a_deleted_parent_refuses_a_reply`): a merge-class change
addressed to a scope a structural change removed is refused, never resurrected.

## Landed: increment 1 (2026-12-07)

`feat/collab-adapter-projection` from `origin/main` `d7d898c8e` holds `crates/collab-adapter`
(`PdfSchema`, `PdfView`, `PdfChange`, `apply`/`submit`) and the five ported cases, with three
named engine edits (`AddAnnotationNamed`, `ReplyToAnnotationNamed`, `SetAnnotationStatusNamed`) so
every replica writes the `/NM` the room accepted. 1 459 lines of code (1 864 with comments and
blank lines): a merge-class change carries its own address, the page cases carry the one-page copy
(base64) as on the branch. The fork branch keeps the fork's `.github/workflows` (the push token has no
`workflow` scope); the local code head `6a1d2dae` on `d7d898c8e` restores them. The head is
**not gated**: the build host rejects both the key and the password (queue item 33), so no PR is
opened. Increment 2 stays as below.

## Fork check of increment 1 (2026-12-08)

`copoka/pdfcraft#2` puts increment 1 in front of the fork's own CI, because the
build host `agents` is still unavailable (`~/.ssh/id_craft_build` absent). The
branch `feat/collab-adapter-projection` is built on the reachable fork base
`main` `981193ad4`: its tree is the current `origin/main` `a9aadfd14` content
plus `crates/collab-adapter`, the three named engine edits, the `xtask` layer
entry and these docs, while `.github/workflows` stays the fork's own set (the
push token has no `workflow` scope; the upstream-ready branch on `origin/main`
keeps upstream workflows and is not pushed). The change against `origin/main`
is 29 files; the 1 609-file count against the old fork base is that base's
4016-commit distance, not this increment.

The first run (head `d2724f733`, run 47972865877) failed on two `clippy`
findings (a needless `mut`, a manual `is_multiple_of`) and on the ported
duplicate-page case, which expected one `/NM` where the whole-page copy carries
the comment and its name twice. Both are fixed in `e93a1f184`; `cargo fmt
--all --check` is clean.

The second run (head `9eaa0a689`, run 47980431357) passes 10 of 11 `xtask`
steps, including `clippy` and every adapter test. The one failure is
`pdfcraft::startup_log`: the app panics in `xkbcommon-dl` because the fork
base's `ci.yml` predates `libxkbcommon-x11-0` (current `origin/main`'s
`ci.yml` installs it). Changing a workflow needs the `workflow` scope, so this
is the platform item, not the adapter. The upstream PR stays the artifact under
a click; neither `#6622` nor `#7657` is touched.

## Deferred, each with the condition to start

- **Merge of `origin/main` into the source branch.** Measured 2026-11-23: 823 behind, 174
  ahead, `git merge-tree` reports 17 conflicted files — `Cargo.toml`, `Cargo.lock`,
  `apps/pdfcraft-web/{Cargo.toml,src/main.rs}`, `crates/engine/src/commands.rs` and ten
  `ui-egui` files. Not merged: the branch is a closed PR and a source, and the port starts
  from `main`; reopening the merge only pays off if the branch is reopened as a PR.
- **Structural scope locks.** Start when the contracts PR opens, with the proposal below.
- **`Texts` for comment bodies and field values.** Start when the `Texts` API lands; then the
  whole-string properties become text properties and the last-writer-wins case disappears.
- **Web session messages and the title bar.** `#716` and `#2108`; the branch's web bridge and
  its pin are the reference.
- **Blob channel for pages over 160 KiB.** RFC §16 gap; refused today, and must stay refused.

## Two gaps to raise on the contracts PR (not local fixes)

1. **A geometric selection has no shared model.** `#160`'s badge control takes a free-form
   `at`, and `#128`'s `selection: Vec<NodeId>` fits an object canvas, not a text range over a
   PDF page. Options: an app-projection extension in the presence message, or a bounded
   per-kind extension keyed by the page node. The PDF adapter can live with either; it cannot
   live with a second presence wire.
2. **Scope locks versus the one-writer lease.** RFC-0020 asks for an opaque scope string per
   non-commuting command. The branch's lease is a scope of one (the page tree) with a TTL and
   refresh, and `base_version == head` is the conflict check. Propose to the contract that
   "lease + head on the page tree" is the submitted form of a page-tree lock, with the
   conformance cases the branch already has (a split addressed to a passed epoch is stale and
   retried; two combines roll back a stale one). If the contract wants real per-scope locks,
   the adapter adopts them; the branch must not keep its own kind.

**Raised 2026-12-07** on `storytold/craft-libs#345` (the only open RFC-0020 surface in
`craft-libs`): [comment 7499097754](https://github.com/storytold/craft-libs/pull/345#issuecomment-7499097754)
— both gaps with the branch's green conformance cases (`two_clients_share_a_selection_without_an_operation`,
`a_split_addressed_to_a_passed_epoch_is_stale_and_retried`, `two_clients_combine_parts_in_order_and_roll_back_a_stale_one`,
`two_clients_reply_with_a_status_and_a_deleted_parent_refuses_a_reply`, the per-kind epoch retries).
The comment is a carrier for the contracts PR, not a change request to `craft-crdt`.

## Measurement

`d375f0595`, 174 commits above the merge base `271e479c5`, 823 behind `origin/main`
`b192e36ff`; line counts are `wc -l` at that head. `#6622` and `#7657` are closed; no open
`copoka` PR remains in this repository.

## Increment 1.5: the TASK §9 matrix without the contracts (2026-12-08T12:48Z)

The adapter's tests now close the TASK §9 matrix that needs no wire, no room and no contracts PR.
`crates/collab-adapter/src/tests.rs` is 512 lines (the page count grows to 5 new cases):

- **Reconnect and catch-up.** A replica reopens from the committed base (the journal cursor is
  the committed version), does not replay a change the base already carries, and applies the tail
  (a reply and a page insert in the room's order) to the head; it then equals the client that
  stayed connected.
- **Three clients, three pages.** Each authors one comment on its own page; the accepted `/NM`
  reaches the other two, no page is renumbered, all three views are equal, and a late joiner
  replays the three changes to the same view.
- **Commenter and viewer.** `Access` gains `Comment`: annotation changes only (comment body,
  reply, delete, restore), while a rotation, page delete, duplicate or form value is refused at
  command entry with the replica unchanged; `View` still refuses even a comment. This is the
  role enforcement `adapters.md` §6 asks for in the schema, not a wire change.
- **Encrypted PDF: refusal.** `PdfAdapter::open` returns `AdapterError::Encrypted` both for a file
  the engine opens with an empty user password (`info.encrypted`) and for one that needs a
  password (`OpenError::NeedsPassword`); never a silent read-only replica.
- **Large document.** A 600-page fixture is commented on pages 0 and 599, rotated on page 300,
  and committed; the reopened file keeps every page, both comments and the rotation.

The only dependency added is `pdfcraft-cos` as a dev-dependency (L1 → L7 is allowed): the
encrypted fixture is a real AES-256 save, not a hand-written `/Encrypt` stub. Wire changes,
presence and the `DocSchema`/`HubAdapter` trait still wait for the contracts PR (increment 2).

## Increment 1.6: the rest of the TASK §9 matrix (2026-12-08T15:00Z)

`crates/collab-adapter/src/tests.rs` closes the matrix cases that still needed no wire. The new
fixtures are built with `pdfcraft_testkit::Pdf` and are the adapter's own work:

- `acroform(initial)`: one page, an `/AcroForm` with one `Tx` field `name` whose `/V` is `initial`.
- `linked_and_bookmarked()`: two pages, an external `/URI` link on page 0 and a two-item
  `/Outlines` tree pointing at pages 0 and 1.

The cases:

- **Field value, compare-and-set, conflict.** The view reads the field and its whole-string value;
  `field.set_value` with the expected head writes and replicates; a stale `expect` is `Conflict`
  with the replica unchanged, and the retry against the head succeeds.
- **One annotation body, two clients.** Both hold the same `annotation.set_contents` base; the
  room orders the first, the second's compare-and-set is refused, then the accepted body reaches
  the second replica and its retry converges.
- **Structural changes with three active participants.** Three clients comment on three pages,
  then follow one ordered sequence (rotate page 0, delete the page that carries a comment, insert
  a whole page from another file). Every replica keeps the same page count, rotation and `/NM`
  set; the comment on the deleted page is gone everywhere.
- **Commit keeps links and bookmarks.** After a comment, `save` reopens with the same `/Outlines`
  titles and pages and the same `/URI` link; the comment sits beside them.

Only `tests.rs` changed besides these docs: no projection or engine edit, no new dependency. The
gate is `copoka/pdfcraft#2`, whose head carries the same tree with the fork's own workflows.

## The fork gate without the workflow scope (2026-12-08)

The fork PR's gate runs the fork base's `ci.yml`, which predates `xvfb` and
`libxkbcommon-x11-0`: `pdfcraft::startup_log` starts the desktop under Xvfb, the vendored winit
X11 backend dlopens `libxkbcommon-x11.so.0`, and the app exits before the first UI frame. The
adapter work is not involved, and changing `ci.yml` needs the `workflow` scope the deploy key
does not have.

`apps/pdfcraft/tests/startup_log.rs` now checks the runtime library first (`ldconfig -p`, then
`LD_LIBRARY_PATH` and the standard library directories) and, when it is absent, prints which
library is missing and why the desktop cannot start, instead of reporting that as a test failure.
Where the library is installed the whole startup check runs unchanged; no production code moved,
no assertion was dropped. The gate branch keeps the fork's `.github` exactly as it was, so the
push needs no workflow scope; its code tree is `origin/main` `48e99a2f6` with only that test edit
and these docs.

### Increment 1.7 — the upstream sync

The truth branch is rebased onto current upstream as a merge (`8da3b18ab` on `75219dc0`,
`origin/main` `48e99a2f6`). The rule for the thirteen conflicted paths is one line: the new
upstream wins wherever it rewrote the file, and our logic is re-applied on top from the tree
that was already carried across the same upstream commit. That keeps "the adapter edits the
document through the engine" unchanged while the desktop's attachment-zone handling (#7888)
and the localization work stay as upstream wrote them. `.github/workflows` is deliberately not
carried over: upstream added workflows the fork cannot push without the `workflow` scope, and
no adapter behaviour lives in them.

`Cargo.lock` needs no separate regeneration — the merged manifests are identical to the gated
tree, and the lock is byte-identical to it. The fork gate (`cargo xtask ci` through
`copoka/pdfcraft#2`) is what proves it once GitHub turns Actions back on for the fork.

### The 2026-12-11 drift

Upstream moved to `98d7fafd3`; the truth branch merges it as `bf5ebef58`, 0 behind and 11
ahead, then one commit further (#9409) as `fa6a08992`. The only conflict is `.github/workflows/release.yml`, resolved to the truth version so
the fork keeps its own workflows and the push needs no `workflow` scope; every other path,
`Cargo.lock` included (upstream's `ecdsa`/`elliptic-curve`/`p521` bumps), merges without a
hand edit. The adapter, the engine and the server crates are untouched by the merge; the host
`agents` gate (`fmt`, `metadata --locked`, `cargo xtask ci`) and the journal entry are in
`STATUS.md`.

## Increment 1.8: presence and the shared-session UX (2026-12-12)

`crates/ui-egui/src/presence.rs` is the TASK §4 surface without a wire change. The model is
app-side and protocol-free: `PresenceView` holds the local participant (`Local`), the other
`Peer`s, each peer's `Selection` in that page's view-space points, the four `Role`s the daemon
enforces and the `SyncState` (`Offline | Connecting | Live | Error`). `PresenceView::single()`
is the default on every `DocView`, so a single-user document has no row, no status line and no
remote paint; the adapter, the wire and the craft-libs pin are untouched.

- The Comments panel draws a `Participants` row above the framework's panel: names, roles and
  pages, with `Role::List`/`Role::ListItem` and the person's name on each item, and the sync
  state as `Role::Status` (an error carries its text). A `Viewer` or `Commenter` is marked
  "View only" / "Comment only" before a click is refused; the local page follows the view each
  pass (`PresenceView::set_page`).
- Remote selections are painted through `PageXform` over the page and its form base, under the
  local tools' overlays, in the peer's `craft_ui::presence::colour_for` colour with a name tag.
- `crates/ui-egui/tests/it/presence.rs` drives the real app: no list alone, a named list with
  roles and pages in a room, the viewer marker and an error's text.

The gate on the host `agents`: `cargo fmt --all -- --check`, `cargo metadata --locked --no-deps`,
`cargo clippy -p pdfcraft-ui-egui --all-targets --no-deps -- -D warnings`, the crate's 493 lib
tests (single-threaded; the LibreOffice conversion case is the known host red) and the 1717
`tests/it` tests pass. `cargo xtask ci` is 9 of 11 as on `origin/main`; its two reds are the host
environment (workspace `clippy` on upstream `crates/render`, the LibreOffice `open_worker` case),
not this change.

## The contracts crate and what increment 2 builds against (2026-12-12)

`storytold/craft-libs#8139` adds `craft-live` (`crates/live`): `Session`, `Presence`, `Invites`,
`Conversations`, `Texts`/`TextEngine`, `MockHub` and `NoLive`, tested in process. The PDF adapter
does not depend on it yet — the fork pin in `apps/pdfcraft-web/Cargo.toml` stays where it is —
but increment 2 (`DocSchema`/`HubAdapter`) is now written against `craft_live::Session` and
`craft_live::MockHub` rather than a local seam, and `PresenceView`'s live feed comes from the same
traits. The six surfaces in this document map one to one: `DocSchema` is the model half,
`HubAdapter` the session half, and the commit path stays app-side.

## Increment 2: the contract seams over `craft-live` (2026-12-12)

`crates/collab-adapter/src/hub.rs` is the increment the plan called `impl DocSchema`/`impl HubAdapter`.
The contracts that landed (`storytold/craft-libs#8139`) are `Session`, `Presence`, `Texts`, `MockHub`
and `NoLive`; they define no trait of their own named `DocSchema` or `HubAdapter`, so those two are
the app-side seams over `craft_live` and add no message: `DocSchema` is the model half (a change ↔
its contract `Body`), `HubAdapter` is the session half (join, submit, replay, presence, text, leave).

- **The pin (ADR-0016 §3).** `craft-live` is a git dependency on `copoka/craft-libs` at
  `bd573ed6ab04b057d404bc99ec2ea3a67c9ec2da`, the head of `feat/live-session-contracts` and PR
  `storytold/craft-libs#8139`. The crate has no dependencies, so it takes one rev of the fork's tree
  and none of the other craft-libs crates move (they stay at the upstream pin). `deny.toml`'s
  `allow-git` gains that one URL, with the same condition; drop the fork pin for the merge commit
  when the PR lands. Moved to `83724dbd82aaa8…`, the `#8201` union head stacked on `#8139`, on
  2026-12-13 (a fast-forward: `bd573ed6` is an ancestor, `crates/live`'s own manifest unchanged);
  `STATUS.md` has the gate.
- **Two classes, unchanged.** A merge-class change (comment, reply, field value) travels as a
  lock-free `Body::Crdt { kind: "pdf.change" }` and is resolved when each replica applies it. A
  structural page change travels as `Body::Command` under the `pdf.page-tree` scope, which the
  session takes for one submission and releases at once; a second client is refused, not queued.
- **Roles.** The app-side `Access` gates a viewer and a commenter before the relay sees a change;
  the contract enforces the same role again (`SessionError::ReadOnly`), so neither layer is the only
  one. A `View` session may still publish presence.
- **Texts.** `annotation.set_contents` and `field.set_value` address `text:annotation:<NM>` and
  `text:field:<name>`. An edit is a sequence of per-character `TextOp`s, each a lock-free
  `Body::Crdt { kind: "pdf.text" }`; the session applies them through the relay's `Texts` engine and
  each replica writes the resolved string. `submit` refuses a whole-string `Set*` change and points
  at `edit_text`; per-user undo submits the edit's inverse operations.
- **Presence.** `publish`/`snapshot` are the contract's latest-wins surface; the model is still
  `PresenceView` in `ui-egui`, which can now take its feed from here instead of a local seam.

Six cases run over `MockHub` in `tests.rs`: two clients converge and a late joiner replays the tail,
the page-tree scope serialises structural changes, roles are enforced at both layers, presence
reaches peers without touching the document, a comment body reads back through `Texts`, and every
change round-trips through its contract body (a foreign kind or an opaque frame is refused).

Gate on the host `agents`: `cargo fmt --all -- --check`, `cargo metadata --locked --no-deps`,
`cargo test -p pdfcraft-collab-adapter` 31 of 31, `cargo clippy -p pdfcraft-collab-adapter
--all-targets --no-deps -- -D warnings`. `cargo xtask ci` passes 9 of 11; the two reds are the host
environment (workspace `clippy` on upstream `crates/render/src/text/layout.rs:291` under stable
1.99.1, and the LibreOffice `open_worker` case), not this change. `cargo deny` passes with the new
source allowed.

Next: when #8139 lands, move the pin to its merge commit and wire `PresenceView::set_peers`/
`set_sync` to a `PdfSession`; then the two whole-string properties move from compare-and-set to the
`Texts` path, and the adoption wave (`contracts-3235-adoption-wave-20261212`) can share this shape.

## Increment 1.9: the live presence feed (2026-12-12)

`crates/collab-adapter/src/presence.rs` closes the feed half of increment 2: `PresenceView` takes
its people from a joined `PdfSession`, not from a local seam. The contract's `Presence` is
latest-wins per peer and kind and its payloads are opaque, so the app names the two kinds it
draws: `pdf.page` (the page, a decimal string) and `craft_live::SELECTION` (JSON
`{page, rects}`, view-space points). `PdfSession::room()` reads the relay's `snapshot` and
assembles `Room { me, peers }` — the local participant from the join, everybody else folded from
their kinds and ordered by identifier. `publish_page`/`publish_selection` write the same kinds;
`None` clears a selection. A payload the app cannot read is dropped and the peer stays, so one
client's version skew never empties the row.

`crates/ui-egui/src/presence.rs` gains `PresenceView::sync_room` (identity and page from the
join, role kept as the app granted it, peers and selections through `set_peers`, `Live` through
`set_sync`) and `sync_failed` (the reason through `Error`). `pdfcraft-ui-egui` now depends on
`pdfcraft-collab-adapter`; the adapter's only new transitive crate is `craft-live`, and the
`craft-libs` pin is untouched. Single-user documents are unchanged: `PresenceView::single()` still
draws nothing and `sync_room` returns before touching it.

Gate on `agents`: `fmt --check` clean, `metadata --locked` OK (the lock gains one dependency
line), `test -p pdfcraft-collab-adapter` 34 of 34, `clippy -p pdfcraft-collab-adapter
--all-targets --no-deps -D warnings` green, `clippy -p pdfcraft-ui-egui --all-targets --no-deps
-D warnings` green, and `cargo test -p pdfcraft-ui-egui --test it presence` 5 of 5. `#8139` is
still `OPEN`, so the `bd573ed6` pin and the compare-and-set `Texts` path stay as recorded.

## Increment 1.10: the app's room driver (2026-12-12)

`crates/collab-adapter/src/transport.rs` is the seam between a joined session and the interface.
`RoomFeed` is what the driver needs from a transport (`local`, `read_room`, `publish_page`,
`publish_selection`); `PdfSession` implements it over `craft_live`, so the app names no wire type.
`RoomPump` owns one feed, the last page it announced and the time since the last read, and its
`tick(elapsed, page)` publishes the page only when the reader turns to a new one and reads the room
on `ROOM_INTERVAL` (250 ms). It is time-free — the caller passes the elapsed time — so the desktop
and the browser run the same driver and the tests never sleep. A failed page publish comes back in
`Step::room` as an error, so the pane says why instead of staying `Live`.

`DocView` gains a `room` driver and `attach_room(pump)`: the view joins its presence pane to the
session's identity and role, and `PdfCraftApp::room_tick` (in `logic`, before any panel draws)
publishes the current page and feeds `PresenceView::sync_room`/`sync_failed` on the cadence. A
single-user document has `room: None`, so its frames, draw path and pane are unchanged.

Gate on `agents`: `fmt --check` clean, `metadata --locked` OK, `test` `pdfcraft-collab-adapter` 35
of 35 (one new pump case: first read, no re-publish inside the interval, one publish per page
turn), `clippy` green for the adapter and `pdfcraft-ui-egui` (all targets, `-D warnings`), and
`cargo test -p pdfcraft-ui-egui` green including the two-client presence case: Bo publishes a page
and selection, Ada's app drives a pump over its own `PdfSession`, the row fills from the room, and
turning Ada's page reaches Bo's room. `.github` is untouched and the `craft-live` pin is unchanged.

## Increment 1.11: the two whole-string properties on `Texts` (2026-12-12)

`crates/collab-adapter/src/text.rs` takes `annotation.set_contents` and `field.set_value` off the
compare-and-set. An edit becomes per-character `TextOp`s (`Body::Crdt { kind: "pdf.text" }`), and the
session submits and applies each through the relay's `Texts` engine — the same surface a replica
reads the resolved string back from. `PdfSession::edit_text(from, to)` seeds a fresh text from the
value the document shows, diffs the longest common prefix and suffix, and returns the sequenced
entries plus `inverse`; `undo_text` submits the inverse as an ordinary edit, so per-user undo never
overwrites a concurrent change. The app keeps a mirror of the operations it published or applied and
lays it out by the engine's causal rule: it never looks inside `TextState`, but it can name the
character an edit deletes and the one an insert anchors after. A session that never received the seed
cannot name those characters and is refused (`Invalid`), not given a duplicated seed. `submit` now
directs a whole-string `Set*` to `edit_text`; the resolved write stays the replica's own step.

The reference engine orders a character's children by identifier, so an insert after a character with
a child falls after that child's subtree: mid-tail inserts append. A replacement that starts at the
head has no anchor and is expressed as a full rewrite of the known characters, which reads correctly
for one editor and still converges. This is the `RgaEngine`'s reference semantics, not a second
protocol; a mature engine behind the same `Texts` trait (#345) keeps the diff and the mirror.
`bd573ed6` and `.github` are untouched.

Gate on `agents`: `fmt --all -- --check` clean, `metadata --locked` OK, `test -p
pdfcraft-collab-adapter` 42 of 42 (seven new cases: the field merge in two orders, the layout under
reversal and repeat, a comment body converging, the inverse undo, the unknown-text refusal, the role
gate, the journaled text tail), `clippy` green for the adapter and `pdfcraft-ui-egui` (all targets,
`-D warnings`), `test -p pdfcraft-ui-egui --test it` 1720 of 1720 (9 ignored). `origin/main` is 0
behind; the fork PR `copoka/pdfcraft#2` carries the same tree.

## Increment 1.12: the cabinet's commit and one role rule (2026-12-12)

`crates/collab-adapter/src/commit.rs` is the app-side half of §5. `CommitRequest` is one commit as
the cabinet receives it — the room's base bytes, their SHA-256, the room's version and the etag of
the copy it replaces — and `callback()` builds the contract body
`{fileId, bytes(base64), sha256, version, expectedVersion}` (`expectedVersion` is absent on a
file's first commit), with the idempotency key `fileId:version:sha256`. `Cabinet` is the transport
the app plugs in, so the adapter names no URL; `CabinetError` carries a stale etag as `Stale` and
its `status()` is the contract's `409`. `CabinetLink::commit` advances the held `{version, etag}`
only on `committed`, so a refused commit is exactly the room staying dirty and the interface's
conflict answer; a link built with `from_copy` (a restart that read `CABINET`) names the copy it
replaces on its next commit. The short commit lock and the publication queue stay the caller's, as
the plan puts them app-side; the daemon that also hosts the control plane is still on
`feature/realtime-collaboration`, not in this tree.

The role gate is now one rule for both classes: `Access::may_change` (a viewer writes nothing, a
commenter only annotation changes) is used by `PdfAdapter::submit` and `PdfSession::submit`, and
`Access::may_edit` holds a commenter to the annotation text and `PdfSession::writable` to it, so the
structural path is a change like any other — the page-tree scope orders it, it does not widen the
role. The relay still refuses a viewer again (`SessionError::ReadOnly`).

`xtask/src/layers.rs` lists the same-layer edge `ui-egui -> collab-adapter` (the presence row and
the room driver of increments 1.9–1.10) as allowed: the adapter carries the PDF projection and no
UI toolkit, and `cargo xtask layers` is green again.

Gate on `agents`: `fmt --all -- --check` clean, `metadata --locked` OK (the lock records the two
already-in-tree crates: `base64 0.23`, `sha2 0.11`), `test -p pdfcraft-collab-adapter` 48 of 48
(six new cases: the callback body and its idempotency key, the stale-etag `409` leaving the link
alone, two accepted commits chaining the etag, the room's base committed and reopened, the role
matrix over both classes, a refused structural change never reaching the relay), `clippy` green for
the adapter and `pdfcraft-ui-egui` (all targets, `-D warnings`), `test -p pdfcraft-ui-egui --test
it` 1720 of 1720 (9 ignored; the `--lib` red is the known host `open_worker` LibreOffice case),
`cargo xtask layers` OK (40 crates) and the xtask suite 76 of 76. `.github` and the `bd573ed6` pin
are untouched; `origin/main` is 0 behind.

## Increment 1.13: the app's Save is the cabinet's commit (2026-12-12)

`crates/collab-adapter/src/commit.rs` gains `SessionSave`, the caller's half of §5 as the app uses
it. It owns a `CabinetLink` and is `&mut`, so one caller publishes a file's base at a time (the
short commit lock); a retryable failure keeps its base in a one-ahead queue (the publication
queue) and `retry()` replays the same bytes, so a lost answer is one version, not two, and a newer
Save waits behind the unanswered base instead of overtaking it. A `409` empties the queue — the
same `expectedVersion` cannot succeed until the operator resolves the cabinet's copy — and
`conflict()` is what the interface shows; the link's version and etag do not move on a refusal, so
the room stays dirty. `from_copy` is the restart that read `CABINET`: the next commit replaces
that copy. `Cabinet for Box<dyn Cabinet>` lets the app pass the transport it has at run time.

In the app, `DocView` gains `attach_cabinet`/`attach_cabinet_from_copy` (and `cabinet()` for the
embedding page): a hosted session's File › Save now commits the document's bytes instead of
writing a file, marks the document saved only on `committed`, and records a `409` as the view's
save conflict (`save_conflict()`) without clearing the dirty mark. Save As and Save a Copy stay
ordinary saves, and a document with no cabinet attached is exactly as before. `room_tick` probes a
waiting publication every eight presence reads (2 s at 250 ms), so a cabinet that was down when
Save ran is asked again; a retried publication does not clear the local dirty mark, because the
document may have moved past the queued base — the next Save publishes the newest one.

Gate on `agents`: `fmt --all -- --check` clean, `metadata --locked` OK, `test -p
pdfcraft-collab-adapter` 54 of 54 (six new cases: the Save→callback→committed path with the next
commit naming the previous etag, the room's base reaching the cabinet and reading back, the stale
etag leaving the room dirty and the link unnumbered, a retry replaying the lost idempotency key
with the newest base behind it, the restart from `CABINET`, and an idle retry), `clippy` green for
the adapter and `pdfcraft-ui-egui` (all targets, `-D warnings`), `test -p pdfcraft-ui-egui --test
it` 1722 of 1722 (9 ignored) including the two new UI cases (Save commits and writes no file; a
stale etag leaves the room dirty, records the conflict and publishes nothing). `.github` and the
`bd573ed6` pin are untouched; `origin/main` is 0 behind.

## Increment 1.14: the Save publishes the room's replica (2026-12-12)

`commit.rs` gains the `RoomBase` seam: the bytes a commit carries as the room's base. Its one
implementation is `PdfAdapter::save`, so the cabinet's copy is precisely what every participant
applied; `SessionSave::save_room` publishes through it, and a replica that cannot write its bytes
is a refusal rather than a fallback. In the app, `DocView::attach_room_base` marks that the
document's edit path joined the session, and Save takes that base instead of `document_bytes`;
a document without a replica keeps the increment 1.13 path. The pin and `.github` are untouched.

## Increment 1.15: the app's edit path through the room's replica (2026-12-12)

`crates/collab-adapter/src/replica.rs` closes the gap 1.14 left open. `Replica` is the seam the
window calls: `submit` maps one engine `Edit` onto a `PdfChange` (a comment, a reply, a field
value, a page rotation, a delete or a duplicate), submits it through the joined `PdfSession`,
applies the accepted change to the session's `PdfAdapter` and returns the edit the window applies
— a comment carries the `/NM` the room names, the two whole-string properties carry the value
`Texts` resolved. `receive` takes one entry the transport handed over, applies it to the same
replica and returns the window edit that shows it; `catch_up` reads the in-process relay's tail
(the relay has no push channel) and drains what a join replayed. `PdfReplica::new` replays the
join's tail first, so a late joiner starts from the room. A comment or style outside the
projection (`ink`, `stamp`, `line`, fill and border properties, multi-page edits) is refused
before the document changes.

In `pdfcraft-engine`, `Session::apply_remote` applies a room change without keeping a local
snapshot: the room's document is the authority, so local undo is an inverse operation and a
snapshot taken before someone else's edit would revert it. In `pdfcraft-ui-egui`,
`DocView::attach_replica`/`replica()` mark the edit path joined the session; `apply_edit` submits
before the window changes, and `PdfCraftApp::poll_room_edits` applies what the relay accepted
(`room_tick` probes every eight presence reads). Save takes the replica's base, not the window's
build. A document without a replica is unchanged.

Gate on `agents` (`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`, `umask 022`): `fmt --all -- --check`
clean, `metadata --locked` OK, `test -p pdfcraft-collab-adapter` 57 of 57, `test -p
pdfcraft-engine` 60 of 60, `clippy` green for the adapter and `pdfcraft-ui-egui` (all targets,
`-D warnings`), `test -p pdfcraft-ui-egui --test it` 1727 of 1727 (9 ignored), including a local
edit reaching the other replica, a remote edit reaching the window, and a single-user document
keeping the ordinary path; `cargo xtask layers` 40 crates OK. `.github` and `bd573ed6` untouched.

## Increment 1.16: ink, line, stamp, multi-page and the room's undo (2026-12-12)

`PdfChange` now carries the shapes the window already draws and the page changes it
already makes. `Mark` gains `Line` (`/LE` endings by their names), `Ink` (strokes) and
`Stamp` (the palette's `StampKind` by `/Name`, a dynamic stamp's `by` line); `PdfSchema`
bounds the new payloads (`Strokes` 1024, `Points` 65 536 across a drawing, `StampText`
256 bytes) and `Mark::check` refuses a locally built mark over a bound, so a local edit
fails where a body read from the wire fails. A custom stamp (its picture is an object
reference no replica holds) and a text box stay outside the projection and are refused
before the document changes.

The structural changes take pages: `RotatePages`, `DeletePages` and `DuplicatePages`
carry `pages: Vec<usize>` and travel as one ordered command under `pdf.page-tree`, so
several pages move in one change and every replica applies the same ordered edit; the
reader still accepts the earlier single `page`/`source` body. A delete keeps a copy per
page (`Applied::page_copies`) and a deleted comment's body (`Applied::body`), which is
what a replica can restore it with.

The room's per-user undo is `Replica::can_undo`/`undo`: the inverse is a new operation,
never a snapshot. An added comment is deleted, a deleted one restored from the body the
room broadcasts, a whole-string property put back by its inverse `TextOp`s through
`undo_text`, a rotation rotated back, the pages a delete removed put back at their
positions, and the copies a duplicate inserted deleted. Only this participant's
submitted edits enter the history; a remote entry never does, so Undo cannot take back a
peer's change. In `pdfcraft-ui-egui`, `history_step` takes Undo from the replica when one
is attached and no longer calls `Session::undo` (the room keeps no local snapshots).

Gate on `agents`: `fmt --all -- --check` clean, `metadata --locked` OK, `test -p
pdfcraft-collab-adapter` 60 of 60, `clippy` green for the adapter and `pdfcraft-ui-egui`
(all targets, `-D warnings`), `test -p pdfcraft-ui-egui --test it` 1728 of 1728 (9
ignored, including the window's Undo taking back only its own edit), `cargo xtask layers`
40 crates OK. `.github` and the `bd573ed6` pin are untouched; `origin/main` is 0 behind.

Next: move the pin to `#8139`'s merge commit when it lands, then take the remaining
projection (`text box`, fill and border style properties, template and replace-pages
changes) and give the room a redo that is an inverse of the undo.

## Increment 1.17: the rest of the projection, and Redo (2026-12-12)

The projection covers the window's remaining comment shapes and page commands. `Mark::TextBox`
(`rect`, `font_size`) crosses as a FreeText comment; `PdfSchema::check_font_size` and
`Mark::check` bound it before a body is written or read. `StyleOverride` adds `fill`,
`border_color` and `border_shape` (`BorderShape::parse` accepts `rectangle`, `oval` and `circle`),
and `style_of`/`style_from` refuse every other style property rather than dropping it.

`SpawnTemplate`, `SetTemplateHidden` and `ReplacePages` are structural changes under
`pdf.page-tree`: the first inserts a copy of a named template page (the adapter checks the name
against the document before the write and records where the page went for its undo), the second
shows or hides a template's own page, and the third rewrites several pages from one source PDF,
keeping a copy per replaced page for its undo. A template or source name is bounded as a
`Document` name; a replace body is a bounded page copy with one source index per replaced page.
`PdfChange::check` is the single bounds gate for `PdfAdapter::apply`, `PdfSchema::body` and the
replica's `submit`.

Redo is the inverse of the undo, submitted as a new operation: a change step stores both the
change and its inverse, and `Replica::redo` resubmits the forward one; a text step stores the
value and recomputes a fresh inverse after each redo, because the undo left the forward
operations' elements as tombstones. Remote entries enter neither history; a new local edit drops
the Redo stack. The UI takes Redo from the attached replica in the same place it takes Undo.

## Increment 1.18: the page-tree remainder (2026-12-12)

`PdfChange` now carries the page commands the window already has. `MovePages { pages, to }` moves a
run of pages as one ordered change (the position clamps to the end), `ReversePages { pages }`
reverses them among their own slots, and `InsertBlankPage { at, width, height }` adds a page every
replica builds from the same numbers. `SetPageBox { pages, which, spec }` sets, resets or insets
one box (media, crop, bleed, trim or art) with `BoxSpec::Remove`, `Rect` or `Margins`. The wire
names are `page.move`, `page.reverse`, `page.insert_blank` and `page.box`; a body is
`{"pages": [...], "box": "crop", "spec": {"margins": [...]}}` and the reader still accepts the
earlier single `page`/`source` shape.

The bounds are one gate again: `PdfSchema::check_page_size` refuses a blank page outside
ISO 32000-2 Annex C's 14 400 pt limit, `check_box_rect` a box that is not four finite numbers
enclosing a point, `check_margins` negative or non-finite margins, and `PdfChange::check` refuses
an empty page list, a reverse of fewer than two distinct pages and removing the media box. A local
change and a body read from the wire fail in the same place, before `PdfAdapter::apply`,
`PdfSchema::body` or the replica's `submit` reaches the document.

The undo keeps what each page had: a move records the order it left and is undone by the
single-page moves that restore the previous order (a non-adjacent block cannot be put back by one
move), a reverse is its own inverse, an inserted blank page is deleted where it went, and a box
change keeps every page's effective box before the change, its undo setting each back with
`BoxSpec::Rect`. The window's edit path maps all four through `PdfReplica`, and a remote change
comes back as the same `Edit`.

Tests: adapter 71/71 (a move, a reverse, a blank page and two boxes converging across replicas;
each one's undo and redo in the room; a commenter's refusal), ui-egui it 1730/1730 (9 ignored,
including a window page change reaching the other replica). Gate on `agents` (`CRAFT_I18N_DIR`,
`CRAFT_FONTS_DIR`): fmt and `metadata --locked` clean, clippy `-D warnings` for the adapter and
ui-egui, `cargo xtask layers` 40 crates OK. `.github` and the `bd573ed6` pin are untouched;
`origin/main` is 0 behind.

Next: move the pin to `#8139`'s merge commit when it lands; then a template's own page as a
revision (a page-tree change that names the template's page rather than spawning a copy).

## Increment 1.19: a template's own page as a revision (2026-12-12)

A page template's own page can now be revised in the room by naming it. `PdfChange::ReviseTemplate
{ name, copy }` (`page.template.revise`, structural) replaces what that page shows — contents,
resources and boxes — with page 0 of a one-page PDF, as Replace Pages does for a page of the page
tree. It is the counterpart of `SpawnTemplate`: the copy is not added to the document, the
template's page itself is rewritten where it lives (hidden in `/Templates` or visible in `/Pages`),
keeping its name, its place in the name tree and the page's links, comments and form widgets.

The engine gains `Edit::ReviseTemplate { name, bytes }`: the organize half is
`revise_template(doc, name, src)`, built on the same `replace_shown` helper as `replace_pages` (now
taking page objects, so a page outside the page tree can be the target). `Session::extract_template`
returns a one-page PDF of a template's own page (hidden or visible): the revision its undo puts
back. Bounds are the one gate again: a template name is bounded as a `Document` name, a copy as a
page copy (160 KiB, `%PDF-`) in `PdfChange::check`, `PdfSchema::body` and the replica's `submit`.

Undo and redo are new operations like the rest: `PdfAdapter::revise_template` keeps the previous
revision (`Applied::template_copy`) when it fits the channel, and `Replica`'s step submits
`ReviseTemplate` with those bytes to undo and the forward change to redo. The window's path maps
`Edit::ReviseTemplate` both ways through `PdfReplica`, so a remote revision arrives as the same
edit; a commenter is refused before the document changes.

Tests: adapter 72/72 (a revision converging across two replicas, the previous revision kept for
the undo, a name the document lacks, a copy that is not a PDF, a copy over the bound, a
commenter's refusal; the room's undo and redo of a revision), organize 252/252, engine 884 + 60,
ui-egui it 1731/1731 (9 ignored, including a window revision reaching the other replica and the
shown template page carrying the revision's size). Gate on `agents` (`CRAFT_I18N_DIR`,
`CRAFT_FONTS_DIR`): fmt and `metadata --locked` clean, clippy `-D warnings` for the adapter and
ui-egui, `cargo xtask layers` 40 crates OK. `.github` and the `bd573ed6` pin are untouched;
`origin/main` is 0 behind (the 2026-12-12 `00ac67ae6` merge with the tab glyph fix is in).

Next: move the pin to `#8139`'s merge commit when it lands (it is still OPEN, measured
2026-12-12); then the remaining control plane (the daemon on `feature/realtime-collaboration`:
`CURRENT`/`journal.jsonl`, the publication queue and the commit callback).

## Increment 1.20: the control plane's store and publication queue (2026-12-12)

The daemon's remainder of §5 is now in this tree, as two modules of the adapter rather than as the
`feature/realtime-collaboration` app: `store.rs` keeps `CURRENT`, `versions/<N>/file.pdf`,
`journal.jsonl` and `CABINET`, replays a base plus the typed tail after it, drops a torn last line
and refuses a corrupt record or marker; `control.rs` is the commit lock (write the base, truncate
the journal, queue the base snapshot) and the publication after it (oldest first, the same
idempotency key on a retry, the queue emptied by a `409`, `resolve` naming the copy an operator
found and the queue rebuilt from `CURRENT` vs `CABINET` on open). `CabinetLink::commit_at`
publishes a base at its own version, so a restart reproduces the interrupted request. The store is
the daemon's state; the window's Save keeps `SessionSave`, and a document with no daemon is
unchanged.

Next: the daemon's room loop over `Control` (socket or host bridge) and the pin move when `#8139`
lands.

## Increment 1.21: the room loop over the control plane (2026-12-12)

`crates/collab-adapter/src/room.rs` drives 1.20's control plane: `RoomLoop` holds the authoritative
replica, the `Control` and the next version, and the transport is the `RoomLink` trait — `next`
returns the messages it has now, `send` takes the answer — so the socket server, the host bridge
and a test script are the same loop. `Inbound` is a join, a submission (`actor`, `Access`, the
boxed `PdfChange` and the room's acceptance time), a commit, a publication retry or a resolution;
`Outbound` is the join's `JoinAnswer` (version, epoch, base, tail), an accepted version with the
publication a forced commit caused, a publication, a resolution or a refusal.

The loop keeps 1.19's role rule and `PdfChange::check` before the document, applies, then records
and syncs the journal before the acknowledgement; a record that fails after the apply poisons the
room (later submissions are refused) instead of acknowledging an edit a restart would lose. The
commit is `Control::commit` under the lock and `Control::publish` after it; `commit_now` resets the
journal counters only once the base is written, so a retryable publication failure is the queue's,
not the journal's. `CommitPolicy` (ops 2000, bytes 8 MiB, idle 300 s; `0` off) is time-free: the
message carries `ms`, and `tick(now_ms)` is the transport's timer. `open` seeds a base-less room
from a cabinet file at version 0 with that etag (the first commit replaces that copy; the seed is
never published) and `resume` publishes a base a restart found ahead of `CABINET`.

Tests: adapter 85/85 — journal-before-answer and replay, the late joiner, the forced commit and
reopen, the role refusal, the lost publication republished with one idempotency key, the idle tick,
the conflict that keeps accepting until resolved, and the scripted link. Gate on `agents`: fmt and
`metadata --locked` clean, clippy `-D warnings` for the adapter and ui-egui, `xtask layers` 40 OK.
`.github` and the `bd573ed6` pin untouched; `origin/main` `217586c32` merged.

Next: the desktop and browser hosts implement `RoomLink` (done in 1.22); the pin moves when
`#8139` lands.

## Increment 1.22: the desktop socket and the browser bridge drive the loop (2026-12-12)

`crates/collab-adapter/src/host.rs` is the transport side of 1.21's `RoomLink` on both shells of
the app. `HostTransport` is what a host supplies — `poll` for the frames it has now, `send` for one
answer, `peers` for who is still there — and the frames are `PeerMessage`/`RoomMessage` as JSON, so
a socket frame and a page message are the same bytes. `HostLink` answers the peer that wrote; when
the room accepts a submission it also sends `RoomMessage::Applied` (the change and the version it
produced) to every other peer, so a participant that did not submit still sees it. A peer that left
is skipped, not an error. `HostDriver` owns the room and the link: `pump(now_ms)` serves what the
transport has and then ticks the forced-commit policy on the host's own clock, so the shell keeps
no timer. A join is answered with the committed base and the journal tail after it, exactly what a
restart replays; join, commit and publication run the one loop of 1.21.

Two hosts implement the seam. `SocketHost` (non-`wasm32`) is the desktop's: a nonblocking loopback
`TcpListener`, one length-prefixed frame per message, per-peer read and write buffers, a 64 MiB
bound, and a peer that closes or overruns is dropped rather than blocking the loop. `BridgeHost`
builds everywhere and is the browser's: one queue pair per peer, filled by the page the app is
embedded in (the `craft-web-host` `postMessage`/`CustomEvent` shape), with `BridgePeer` writing the
wire messages and reading the answers.

Tests: adapter 88/88 — the page bridge with two peers (join's base and tail, an accepted change
broadcast to the other peer with the same body, a viewer refused and still connected, a commit
publishing the room's base), the host clock committing on idle and nothing before, and the real
loopback socket with two dialled peers (two joins, a broadcast, a refusal, a commit). Gate on
`agents` (`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`, `umask 022`): `fmt --all -- --check` clean,
`metadata --locked` OK, `clippy -p pdfcraft-collab-adapter --all-targets --no-deps -D warnings`
green, `cargo check -p pdfcraft-collab-adapter --target wasm32-unknown-unknown` green, and `cargo
xtask layers` 40 crates OK. `.github` and the `bd573ed6` pin are untouched.

Next: the cabinet's HTTP callback behind `Cabinet` so a shell can attach `HostDriver` with a real
publication target; the pin moves when `#8139` lands (still OPEN).

## Increment 1.23: the cabinet's HTTP callback behind `Cabinet` (2026-12-12)

`crates/collab-adapter/src/http.rs` is the commit endpoint as a `Cabinet`, so a shell hands
`RoomLoop`/`Control`/`CabinetLink` a real publication target instead of a test double. `HttpCabinet`
parses a plain `http://host[:port]/path` URL (a `https://` one is refused, not downgraded: TLS and
the page's `fetch` are `craft-cloud`'s half), sends the `CommitRequest::callback()` body as
`POST` JSON with an optional bearer token, and maps the answer back: `200/201` with
`{version, etag}` is `Committed`, `409` is `Stale {expected, actual}` with the copy the cabinet
names, anything else is a retryable `Unavailable`. It owns no version and no timer — the link and
the queue stay where 1.12/1.20 put them — and uses `std` only (the licence rule allows no new
dependency, so no HTTP crate and no new pin). The module is `#[cfg(not(target_arch = "wasm32"))]`,
so the browser host keeps its page bridge and the wasm check is unaffected.

Tests: adapter 90/90 — the callback's `POST` body carries `fileId`, `version`, the bytes' `sha256`
and, on the second commit, `expectedVersion`; a `409` names both copies; and `HostDriver` over
`BridgeHost` joins, accepts an edit, commits, and the room's base reaches a real loopback HTTP
endpoint, whose `committed` answer the peer sees as `Published`. Gate on `agents`
(`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`, `umask 022`): `fmt --all -- --check` and `metadata --locked`
clean, `clippy -p pdfcraft-collab-adapter --all-targets --no-deps -D warnings` green, the wasm32
check of the adapter green. `cargo xtask ci` passes 9 of 11 steps; the two reds are the known host
ones (upstream `crates/render` under clippy 1.99, the LibreOffice `open_worker` test), equal to
`origin/main` (`git diff origin/main` on both files is empty). `.github` and the `bd573ed6` pin are
untouched; `origin/main` `217586c32` is merged (`0` behind).

Next: attach the desktop host and the HTTP cabinet in the app's `room_tick` behind the `collab`
feature, then the pin move when `#8139` lands (still OPEN).

## Increment 1.24: the desktop room in the app's `room_tick` (2026-12-12)

`crates/collab-adapter/src/hosted.rs` opens the room a window owns. `HostConfig::from_env` reads
`PDFCRAFT_COLLAB_LISTEN` (the loopback address; unset means the feature is off), `PDFCRAFT_COLLAB_FILE`
(the cabinet's `fileId`), `PDFCRAFT_COLLAB_DATA` (the state folder, default
`$TMPDIR/pdfcraft-collab`), `PDFCRAFT_CABINET_URL` and the optional `PDFCRAFT_CABINET_TOKEN`; a
`fileId` is slugged into one directory under the data folder, so it cannot name a path outside it.
`HostedRoom::open` binds the socket first, builds `HttpCabinet` (token included) and opens the
`RoomLoop` with the window's own bytes as the `Seed`: the first commit publishes version 1 with no
`expectedVersion`, and a room directory that already has a committed base reopens that state and
ignores the new seed, exactly like the daemon's restart. `pump`/`pump_at` run the one loop of 1.21
on the room's own clock, and `conflict`/`pending`/`poisoned`/`version`/`peers` are what a window
shows.

The app wires it behind a new `collab` feature (off by default, passed through by
`apps/pdfcraft`): `DocView` gained `hosted: Option<HostedRoom>` with `attach_hosted_room` and
`hosted_room`/`hosted_address`, and `PdfCraftApp::room_tick` calls `hosted_room_tick`, which reads
the environment once, opens the active document's room once from `Session::save_full_bytes`, then
pumps every hosted room per frame; a cabinet `409` lands in the same `save_conflict` field a hosted
Save shows, and the room's cadence keeps the frames coming. A failure to open is recorded in
`hosted_error` and not retried per frame. Without the feature no field exists, no socket opens and
the window is the single-user editor it was. The window's own edits are not submitted into the room
yet: this increment opens it and publishes what its participants committed; the local edit path is
1.15's replica joining the same room in a later increment.

Tests: adapter 94/94 (the config's on/off/incomplete/broken cases and the `fileId` slug; the hosted
room serving a dialled socket peer with the join's base, an accepted edit and a commit published to
a real loopback HTTP endpoint, with the callback body's `fileId`/`version` and no `expectedVersion`;
a reopened directory keeping its committed base and ignoring the new seed while publishing nothing
again); ui-egui `it` 1734/1734 with `--features collab` (9 ignored, 1743 cases in all) — the two new cases drive the
window's `room_tick`: a dialled participant joins, submits and commits, the cabinet's stub receives
one base, `hosted_room().version()` counts it, and a window with no room attached stays single-user.
Gate on `agents` (`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`, `umask 022`): `fmt --all -- --check` and
`metadata --locked` clean, `clippy -p pdfcraft-collab-adapter --all-targets --no-deps -D warnings`
and `clippy -p pdfcraft-ui-egui --features collab --no-deps -D warnings` green, the wasm32 check of
the adapter green, `cargo xtask layers` 40 crates OK. `.github` and the `bd573ed6` pin are
untouched; `origin/main` is `0` behind.

Next: submit the window's own edits into the hosted room (the local replica path over
`HostDriver`), then the pin move when `#8139` lands (still OPEN).

## Increment 1.25: the window's own edits in the hosted room (2026-12-12)

`crates/collab-adapter/src/hosted.rs` closes 1.24's gap. `HostedReplica` is the window's edit path
when it hosts the room: its own `PdfAdapter` copy opens from `HostedRoom::base_bytes()` (the
room's committed base plus its journal), and every window `Edit` is mapped with the same
`change_of` the relay replica uses — now a free function beside `window_edit_of` and `step_of` in
`replica.rs` — checked against the projection's bounds, submitted through `RoomLoop::submit` with
the same role/journal/forced-commit order a peer's change takes, then applied to the window's copy.
The host is not a peer, so `HostLink::broadcast` sends an accepted local change to every connected
peer; a peer's accepted change is read from `HostDriver::take_accepted` after `pump`, applied to the
window's copy and handed to the window on `catch_up`. Per-user undo is a new change: `Step` and
`step_of` are reused, a whole-string edit's inverse is the previous value (the hosted room has no
`Texts`), and undo/redo submit through the same room. `DocView` stores a `HostedReplica`, answers
`has_room` and runs the room path through `with_room_replica`, so `apply_edit`, `history_step` and
`poll_room_edits` see the hosted room as they see a relay replica. The `collab` feature stays off by
default: a window without a room keeps the single-user path, and a window with a relay replica is
unchanged.

Tests: adapter 97/97 (three new: the window's edit accepted and broadcast to a dialled peer with the
`host-c*` name; a peer's change reaching the window's copy through `catch_up` and never entering its
undo; the window's undo as version 2, broadcast as `annotation.delete`); ui-egui `it` 1736/1736 with
`--features collab` (9 ignored) — two new cases drive a real window: `apply_edit` accepted by its
room and seen by the dialled peer, and a peer's note shown on the window's own poll cadence. Gate on
`agents` (`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`): fmt and `metadata --locked` clean, adapter and
ui-egui (`--features collab`) clippy `-D warnings`, wasm32 check of the adapter, `cargo xtask
layers` 40 crates OK. `.github` and the `bd573ed6` pin are untouched; the only red is the known host
env case (`open_worker`, LibreOffice installed).

Next: File › Save in a hosted window commits the room (the control plane's `commit_now`) instead of
writing a file; the pin moves when `craft-libs#8139` lands (still OPEN, head now `a2dacd5e28`).

## Increment 1.26: File › Save in the hosted window is the room's commit (2026-12-12)

`HostedRoom::commit_now` and `HostedReplica::commit_now` expose the room loop's commit lock to the
window: the room's replica becomes the base at its last accepted version, the journal that base
contains is dropped, and the base goes to the control plane's publication queue, which runs after
the lock — the same path a peer's `Commit` and a forced commit take, so Save and a forced commit
cannot produce two versions. The answer is the contract's `SaveAnswer`: `Committed {version, etag}`
is the receipt, `Idle` means nothing is waiting, and a refusal (an unreachable cabinet, a `409`)
leaves the base queued and the room dirty. The window reads `Idle` as saved only when
`HostedRoom::published` says the cabinet named a copy: a room the cabinet has never taken has no
base to publish without an edit (its first base is version 1), so that Save is refused rather than
staged as saved.

`PdfCraftApp::save_then` takes this path for `SaveTarget::InPlace` when the view hosts a room
(`DocView::hosted_room`), before the 1.13 cabinet link and the ordinary file save: the bytes the
document is marked saved at are the room's (`Replica::base`, the room's own committed base plus
journal), never the window's build. `Save As` and `Save a Copy` stay ordinary saves, and so does
every document without a hosted room — a relay replica, a 1.13 cabinet link and a single-user
window keep the paths they had. An accepted commit clears `save_conflict` and marks the document
clean; an offline Save shows the error, leaves the document dirty and writes no file; a `409` is
the same conflict surface 1.13 introduced.

Tests: adapter 100/100 (three new: a hosted window's Save commits version 1 with the base's
SHA-256, `CURRENT` holding that base and an empty journal; a Save with the cabinet's port closed is
refused twice, the base staying queued and nothing but the room's folder appearing beside the
document; an unedited room answers `Idle` and is not `published`); ui-egui `it` with `--features
collab` (two new: File › Save in a hosted window commits once, marks the document saved and opens
no picker; the offline case keeps it dirty and still writes no file). The standalone file save is
the existing `save_writes_an_incremental_update_and_clears_dirty`.

Next: a cadence for a queued hosted publication (the daemon's `spawn_publication_retries` has no
window counterpart yet; today the next Save retries it), then the pin move when `craft-libs#8139`
lands (still OPEN).

## Increment 1.27: the hosted room runs on its own worker (2026-12-13)

`crates/collab-adapter/src/worker.rs` takes the whole hosted loop — socket, journal, commit lock and
publication queue — off the window's thread. `RoomWorker::spawn` moves a `HostedRoom` onto a
thread; the window sends `RoomCommand::Submit`/`Commit`/`Publish` and reads `RoomUpdate`s back on a
later frame, so no frame serves the socket and no click waits for a cabinet. A submission is a
channel send applied to the worker's replica in the order the window made it; the host's accepted
change is broadcast by the worker, exactly as 1.25 did on the window's thread. `HostedReplica`
keeps the window's copy of the document, applies each edit at once and reads the room's reports in
`pump`; `request_commit` queues the Save and returns, and `finish_hosted_save` (`app.rs`,
`editing/save.rs`) runs the pending save's continuation when `Committed {version, etag}`,
`Idle` or `Refused` arrives — a refusal/failure is a notice, the document stays dirty and nothing is
written beside the cabinet's copy. `version`/`pending`/`published`/`conflict`/`poisoned` come from
`RoomStatus`, sent only when it changed; `HostedRoom::commit_now` now also restarts the publication
retry cadence after a refused attempt, so a down cabinet is asked every 5 s instead of every tick.
The 1.13 cabinet contract (`Cabinet`/`SessionSave`) and the single-user path are unchanged, and
`collab` stays off by default.

Tests: adapter 112/112 (new: a slow cabinet answers while the window keeps drawing — `request_commit`
returns in under 200 ms, the receipt arrives on a later tick; a queued publication is republished by
the room; the existing 1.25/1.26 cases now drive the room through the worker); ui-egui `it` with
`--features collab` 1739/1739 (9 ignored), where a hosted Save returns before the cabinet answers
and the document is marked saved only when the receipt arrives.

Gate on `agents` (`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`, `umask 022`): fmt and `metadata --locked`
clean, adapter clippy `-D warnings`, ui-egui clippy with `collab`, wasm32 adapter check, `cargo
xtask layers` 40 crates OK. Drift `origin/main` 53 commits merged; `.github` and the `bd573ed6` pin
untouched.

Next: the page bridge (`BridgeHost`) under the worker — the browser half — and the pin move when
`craft-libs#8139` lands.

## Increment 1.28: the browser room under the worker (2026-12-13)

`crates/collab-adapter/src/bridge.rs` opens the page's half of a hosted room. `BridgeRoom` is the
`HostDriver` over `BridgeHost` — the page bridge carries the participants, the cabinet is whatever
the build attaches — with the same commit lock, forced-commit policy and publication-retry cadence
as the desktop's `HostedRoom`: `attach` admits a participant, `pump_at(now_ms)` serves the bridge
on the page's clock, `commit_now` runs the Save, and `room()`/`version()`/`pending()`/`conflict()`
feed the shell. `worker.rs` grows the `HostedLoop` trait both rooms implement, so `RoomWorker` and
the new `InlineRoom` share `RoomCommand`/`RoomUpdate`/`RoomStatus`: on the desktop the loop runs on
its thread; a page has no thread to move it to, so its worker calls `InlineRoom::tick(now_ms)` with
the requests in the same order and reads the same answers through `RoomWorker`.
`PUBLICATION_RETRY_MS` moved to `worker.rs` for both, and a base the retry publishes is reported as
`RoomUpdate::Published`, so the page's window learns the publication reached the cabinet exactly as
the desktop's does. The 1.13 cabinet contract (`Cabinet`/`SessionSave`) is untouched, and the
module builds on every target, so the wasm check covers it.

Tests: adapter 114/114 (two new: two page peers join, submit and commit through `InlineRoom` over
`BridgeRoom` — a peer's change reaches the page's own window and the page's edit reaches both
peers; and a down cabinet's queued base is retried on the page's clock, with nothing attempted
inside the cadence).

Gate on `agents` (`CRAFT_I18N_DIR`, `CRAFT_FONTS_DIR`, `umask 022`, `-j 4`): fmt and
`metadata --locked` clean, adapter 114/114, adapter clippy `-D warnings` and the wasm32 check
green, `cargo xtask layers` 40 crates OK. `cargo xtask ci` is 9 of 11: the reds are the known
environment ones — upstream `crates/render` clippy under stable 1.99.1, and the workspace test
step (9964 of 9966) with the LibreOffice `open_worker` case and the timing flake
`full_screen_press_made_during_a_transition_opens_nothing_when_released`, which passes alone. All
three files are `git diff origin/main` empty, so none is this change.

## Increment 1.29: the page's room in the app tick (2026-12-13)

The page's room now runs in the window's own tick. `crates/collab-adapter/src/worker_replica.rs`
holds the edit path over any `RoomWorker` — the window's copy, the queued submission applied at
once, a peer's accepted change read off the worker and returned as the window edit, per-user
undo/redo and the Save answers — so the desktop's `HostedReplica` and the page's `PageReplica`
share it instead of keeping two copies. `bridge.rs::PageReplica` wraps an
`InlineRoom<BridgeRoom<C>>` and the shared copy: `tick(now_ms)` runs the page's loop and then reads
its reports, `attach()` admits a participant to the bridge, and `request_commit`/`take_commits`
are the Save. `worker.rs` gains `InlineRoom::room_mut` for that admit.

`DocView` grows `page` (feature `collab`, every target): `attach_page_room`, `page_room`,
`has_room`/`with_room_replica`/`can_step` include it, so `apply_edit` and `history_step` take the
page room's path exactly as the desktop room's. `PdfCraftApp::page_room_tick` in `room_tick` ticks
each page room on the app's clock (`input.time`), feeds `save_conflict` from the cabinet's refusal,
and finishes a Save on the frame its receipt arrives; a peer's edit reaches the window through the
existing `poll_room_edits` cadence. `save_then` sends File › Save (`InPlace`) to the room's commit
for pages too, with `PageSave` as the pending continuation. `apps/pdfcraft-web` passes the `collab`
feature through, so the wasm build carries the same path. The wire payload, the 1.13 cabinet
contract and the single-user app are unchanged; the page's real cabinet (`fetch`) stays
`craft-cloud`'s half, as `http.rs` says.

Tests: adapter 117/117 (three new: two pages converge through the bridge — a participant's change is
the window edit that shows it and the page's edit reaches both peers; a reconnecting page catches up
from the tail before the commit and from the base after it; a viewer is refused and the window and
version do not change). ui-egui `it` 1740/1740 with `--features collab` (9 ignored; one new: the
app's `room_tick` serves a page room — join, the window's edit reaching the participant, the
participant's note reaching the window, and Save committing to the cabinet). `cargo xtask ci` is 9
of 11, red only on the known environment clippy (`crates/render/src/text/layout.rs:291`) and the
LibreOffice `open_worker` test; `.github` and the `bd573ed6` pin untouched.

`acceptance.md` maps the eleven `TASK.md` acceptance criteria and the §9 test matrix to the
adapter's tests and increments (2026-12-13).

Next: the page's cabinet over `fetch` (craft-cloud's half) and the pin move when
`craft-libs#8139` lands (still OPEN).

## Increment 1.30: the daemon in the truth — TLS/WebSocket over the room loop (2026-12-13)

`apps/pdfcraft-collab-server` (package `pdfcraft-collab-daemon`) is the server shell the adapter
never owned. It adds no room logic: each file is one `RoomLoop` driven by `HostDriver`, the
cabinet is `HttpCabinet`, and the durable state is the adapter's `Store` (`CURRENT`,
`versions/<N>/file.pdf`, `journal.jsonl`, `CABINET`). The crate is native-only and Exempt in
`xtask/src/layers.rs`, so it is not part of the wasm set and no app links it.

- `auth.rs` verifies the cabinet's HS256 or RS256 ticket (exactly one scheme at start-up); the
  ticket's `sub`/file/role are the only identity a connection has. `ws.rs` binds a connection to
  one room by the ticket's file, rewrites every `submit` frame's `actor` and `access` from the
  ticket, and refuses `commit`/`publish`/`resolve` for a role that may not edit. Frames are the
  adapter's `PeerMessage`/`RoomMessage` JSON, so the same bytes serve this daemon and the hosts.
- The listener is WebSocket with an optional `--tls-cert`/`--tls-key` (the PEM reader and rustls
  server live in `ws.rs`; without them a reverse proxy terminates TLS). Limits: connections,
  rooms, frame (the adapter's 64 MiB), inbox, outbound queue, handshake and poll timeouts.
- `service.rs` answers `/health` (JSON; `ok:false` on a poisoned journal or a room error) and
  `/metrics` (Prometheus: rooms, clients, forced commits, publication retries, errors, per-room
  version/epoch/peers/conflict/read-only/pending). The cabinet's control plane is
  `POST /v1/sessions` (create from inline bytes + etag, `409` on a moved copy, `403` for a
  `url` source in this build), `.../{fileId}/resolve` and `.../{fileId}/revoke`; every request
  carries the ticket, and only an owner/editor ticket may use it.
- `daemon.rs` owns the registry and counters: `--documents` seeds rooms for development, reopen
  replays the base and journal, a seed whose etag differs from the room's copy is a conflict, and
  a queued publication retries on the daemon's clock (5 s). Without `--callback-url` the dev
  `LocalCabinet` applies the same `409` contract in memory.
- Limits, the ticket and the three endpoints are documented in `INTEGRATION.md`; the daemon never
  logs a token, a comment body or a PDF byte. The `bd573ed6` pin and `.github` are untouched.

Tests: daemon 23/23 (lib + bin + `tests/daemon.rs`): an accepted change survives a restart as the
base; a seed with another etag is a conflict; an editor's change reaches a second WebSocket client
while a viewer is refused; a ticket for another file is refused at the handshake; `/health` and
`/metrics` report the room; the control plane creates, reopens and refuses a URL/viewer request.
Gate on `agents`: fmt, `metadata --locked`, daemon clippy `-D warnings`, `cargo xtask layers`
41 crates OK; full `cargo xtask ci` is reported in `STATUS.md` (the known environment reds remain
`crates/render` clippy under stable 1.99.1 and the LibreOffice `open_worker` case).

Next: wire the daemon's WebSocket client into the page host (`craft-web-host`/`craft-cloud`'s
half) and take the pin move when `craft-libs#8139` lands (still OPEN).

## Increment 1.31: the page's WebSocket client to the daemon (2026-12-13)

The daemon (1.30) had a listener no shipped shell dialled. The page now has the client half; the
frames are the same `PeerMessage`/`RoomMessage` JSON, so no wire changed.

- `crates/collab-adapter/src/client.rs` — `RoomClient` over a shell's `ClientTransport`: `join`
  asks for the committed base and the journal tail, `submit`/`commit`/`publish`/`resolve` write
  one `PeerMessage` each, and `pump` turns `RoomMessage` into `ClientEvent`
  (`Joined { version, epoch, base, tail }`, `Accepted`, `Applied`, `Published`, `Resolved`,
  `Refused`, `Closed { reason }`). The transport reports `Connecting`/`Open`/`Closed`, so a page's
  join written before `onopen` waits in the socket instead of failing.
- `apps/pdfcraft-web/src/room.rs` — the browser transport: a `web-sys` `WebSocket` with the
  ticket as the `pdfcraft`/`ticket.<jwt>` sub-protocol pair (a browser cannot set an
  `Authorization` header, and the token stays out of the URL), binary `ArrayBuffer` frames, a
  bounded opening queue, and the close frame's reason. `?room=<ws-url>` with
  `#ticket=<jwt>&role=<role>` starts it; the shell drawing its events is the next step.
- `apps/pdfcraft-collab-server/src/ws.rs` — a revoked session, a missing room, a full room and a
  protocol close now carry a close frame with a reason (`session revoked`, `room unavailable`),
  so the page can show why it disconnected instead of a bare drop. The handshake and role rules
  are unchanged.

Tests: daemon `tests/page_client.rs` drives the adapter's driver over a real listener. Two editors
(one with the native `Authorization` header, one with the browser's sub-protocol pair) converge:
the submitter gets `Accepted { version: 1 }`, the other `Applied` with the same change, and a late
joiner gets `Joined` with version 1 and the one-change tail. A viewer ticket with a client labelled
`Edit` is refused `forbidden` on `submit`, `commit` and `publish`, which is the daemon winning over
the label. A stub cabinet's `409` reaches the client as `Published(Refused { kind: "conflict" })`,
and a revoked session closes with `reason == "session revoked"`. Unit cases pin the frame JSON.

Gate on `agents`: fmt, `metadata --locked`, adapter and daemon clippy `-D warnings`, adapter,
daemon and the new page-client tests, `wasm32` check of the adapter and `pdfcraft-web --features
collab`, `cargo xtask layers` — the exact counts are in `STATUS.md`. `.github` and the `bd573ed6`
pin are untouched.

Next: draw the room's events in the page window (`DocView` attach and `room_tick`), then the pin
move when `craft-libs#8139` lands (still OPEN).

## Increment 1.32: the room's events in the page window (2026-12-13)

The client (1.31) pumped the daemon's frames and the window drew none of them. This increment is
the seam: the page's document is now the room's copy, and every accepted change is an edit the
window applies, so a peer's write shows up without a reload.

- `crates/collab-adapter/src/page_client.rs` — `ClientRoom` holds `RoomClient<Box<dyn
  ClientTransport>>` and the window's `PdfAdapter`. The join's base opens that copy and its tail is
  replayed into it; `Applied` becomes `window_edit_of` + `apply`, and the edit waits for the
  window in `take_edits`. `Published`/`Idle`/a `conflict` become `SaveAnswer`s the Save path reads;
  `Resolved` and `Refused` are surfaced; `Closed { reason }` sets `ClientLink::Down { reason }`.
  The type is a `Replica`: a viewer's `submit`/`commit` is refused before the wire (the daemon
  refuses it again), and Undo/Redo submit the inverse/forward change as new operations. Text
  properties travel whole-string here, matching the room loop (no `Texts` session on this side).
- `crates/ui-egui`: `DocView::attach_client`/`client_room`; `has_room`, `with_room_replica` and
  `can_step` include the client so the window's edit path and Save go through it.
  `PdfCraftApp::attach_page_client` holds it until `Joined`, then `attach_joined_client` attaches
  to a document already holding the committed bytes (no reload) or opens the base as the room's
  document; `page_room_tick` ticks the client each frame, applies `take_edits` through
  `apply_remote_edit`, writes the conflict, and feeds `PresenceView` with the role and the link
  (`Connecting`/`Live`/the close reason). File › Save at `InPlace` is the room's commit; a viewer
  reads `View only` and does not commit. Without `?room=` no client exists and the window is the
  single-user editor it was.
- `apps/pdfcraft-web`: `client_from_window()` builds the `ClientRoom` from `?room=`, `#ticket=`
  and `?role=`; the window ticks it, so the old 100 ms console pump is gone. A room page takes its
  document from the room's base, not `?file=`; `?name=` names the tab and `?author=` the actor.

Tests: `crates/ui-egui/tests/it/page_client.rs` drives the real daemon listener behind a
`tungstenite` `ClientTransport`: a second editor's note reaches the first window's open document
(annotation present, version counted), a revocation closes the socket and the participants row
shows `Sync error: … session revoked`, a viewer's edit is refused and the document unchanged, and
a window without a client stays single-user. Four unit cases in `page_client.rs` pin the join/tail
fold, the applied edit, the viewer gate and the close reason.

Gate on `agents`: fmt, `metadata --locked`, adapter 121/121, ui-egui `it` 1745/1745 (9 ignored,
`--features collab`), clippy adapter and ui-egui `-D warnings`, `wasm32` check of `pdfcraft-web
--features collab`, `cargo xtask layers` 41 crates (the daemon joins the test graph as a listed
dev edge; the product graph is unchanged). `.github` and the `bd573ed6` pin are untouched; drift
`origin/main` is 0 behind with a clean merge.

Next: the pin move when `craft-libs#8139` lands (still OPEN), then the remote caret
(`accessibility-panel`).

## Increment 1.33: the remote caret in the page window

`pdf.caret` is the third app-chosen presence kind (`crates/collab-adapter/src/presence.rs`):
`PageCaret { page, offset: [x, y] }` in the page's view space, JSON `{"page":N,"offset":[x,y]}`,
and `RoomPeer` carries it beside the page and the selection. It is a point, not a selection: a
reader with nothing selected still shows where they are about to write.

The daemon's wire stays the host's own JSON. `PeerMessage::Presence { actor, name, access, kind,
payload }` (payload base64) has its `actor` and `access` rewritten from the ticket exactly as a
change does, and `HostLink` relays it to the other peers as `RoomMessage::Presence` **without**
handing it to the room: presence is ephemeral and the room's document has nothing to apply. The
join answer names the snapshot (`Joined { …, presence }`), so a late joiner draws the carets that
are already here, and a peer the transport stops listing is announced with `RoomMessage::Left {
peer }` — no caret outlives its reader. The snapshot is latest-wins per peer and kind, and the
relay never journals anything.

`RoomClient`/`ClientRoom` fold the frames into `ClientEvent::Presence`/`Left` and expose
`ClientRoom::room()` (me plus the peers in a `Room`) and `publish_caret` (a viewer is refused
before the wire, an unchanged caret is not repeated). `PageSession::caret_of_text` is the app's
source: the head glyph of the text selection, one text line tall, in view space. `page_room_tick`
publishes it only when the role may write and feeds `PresenceView` from `peers_of(&client.room())`
every frame; `paint_remote` draws a peer's caret as a one-point line through `PageXform`, with the
peer's name on the tag above it. A single-user window has none of this: no room, no caret.

Tests: adapter 125/125 — the host's relay, join snapshot and leave (`host::tests`), and the page
client's presence fold, viewer refusal and change-only publish; daemon 26/26;
`crates/ui-egui/tests/it/page_client.rs::a_peers_caret_reaches_the_page_window_and_leaves_with_the_peer`
over the real listener — the second client's caret shows in the first window with its name in the
participants row and goes away when that socket closes.

Next: the pin move when `craft-libs#8139` lands (still OPEN), then the page's cabinet over `fetch`
(craft-cloud's half).

## Increment 1.34: the page's cabinet over `fetch`

The cabinet's commit is synchronous: `Cabinet::commit` owns a desktop socket and answers inside
the call. A browser's `fetch` cannot — it resolves on a later microtask — so increment 1.34 splits
the contract in two without moving what travels:

- `crates/collab-adapter/src/sink.rs` — `CommitSink` is the shell's half: `send(request)` starts
  the transport and `take()` hands back the answers that arrived since the last call, each with the
  request it belongs to. `SinkCabinet<S: CommitSink>` is the room's half, a `Cabinet` that starts
  one request and answers `CabinetError::InFlight` until the shell has the answer, then returns it
  matched by the `fileId:version:sha256` idempotency key. One commit is in flight at a time, so a
  newer base cannot overtake the one whose answer was lost.
- The contract gains only timing outcomes: `CabinetError::InFlight` (not a failure; the base stays
  queued), `CabinetError::Forbidden` (the cabinet's `403`: a viewer may not commit — the link's
  queue is emptied and the refusal is shown) and `AdapterError::Pending`/`SaveAnswer::Pending`
  (the transport has the base and has not answered). `SessionSave` and `Control` keep the queue
  front on `Pending`; nothing is renumbered or flagged, so the link's version and etag advance only
  on the answer. `Publication` carries `Pending` on the host wire for the same reason.
- `apps/pdfcraft-web/src/cabinet.rs` — the page's transport: `POST` of `CommitRequest::callback`
  (`{fileId, bytes(base64), sha256, version, expectedVersion}`) with the ticket in
  `Authorization: Bearer …`, `200`/`201` read as `committed {version, etag}`, `409` as
  `Stale { expected, actual }` (the copy the cabinet holds, by etag or version), `403` as
  `Forbidden`, anything else as `Unavailable`. A `fetch` task answers into the shared queue and
  wakes the window; a lost answer is the same key on the room's next retry. Shell parameters:
  `?cabinet=<url>`, `#ticket=<jwt>` (a fragment — the token stays out of the request line and the
  server log), `?file-id=<id>`, and `?version=<n>` with `#etag=<etag>` for a rejoin.
- The window: `PdfCraftApp::attach_page_cabinet` (from the shell's `?cabinet=`),
  `page_cabinet_tick` attaches it to the active document once that document is open (a document
  already in a room keeps the room's commit), File › Save is `SessionSave`'s commit as in 1.13,
  and a `Pending` answer remembers the save as `SessionSavePending`; `retry_session_save` finishes
  that same save when the answer arrives, so the document is marked saved only at the bytes the
  cabinet took. The pending save lives outside the `collab` feature (the cabinet link exists
  without it), and `PageSession::caret_of_text` is now gated to `collab`, which is the only path
  that reads it. A page without `?cabinet=` is the single-user editor it was.

Tests: adapter 129/129 (four new: a pending base stays queued and the link does not move until the
answer; a pending commit holds its `expectedVersion` and a `409` keeps the copy it named; a `403`
is a forbidden commit, never retried; a room's `Control` settles its marker and drains the queue
on the answer) plus the ui-egui case
`editing::a_page_saves_through_a_transport_that_answers_on_a_later_frame` (the click returns, the
document stays dirty, the receipt on a later frame finishes the save); `apps/pdfcraft-web` native
tests 10/10 (seven of them the cabinet's) pin the `committed`/`409`/`403` mapping, the callback
body and the sink round-trip.

Next: the pin move when `craft-libs#8139`/`#8201` land, then the page's own room in the web shell
(the page bridge needs a browser store before `BridgeRoom` can open there).

## Increment 1.35: the page's room in a browser store (2026-12-13)

`BridgeRoom` had no place to live between page loads: the adapter's `Store` is a directory
(`CURRENT`, `versions/<N>/file.pdf`, `journal.jsonl`, `CABINET`) and a page has no filesystem it
can call synchronously. The store gained the same state in memory and one portable form, not a
second protocol:

- `Store::in_memory()` keeps the base, the journal and the cabinet marker in the store value;
  every method keeps its existing contract whichever backing runs.
- `Store::snapshot()` writes that state as one JSON value (`{version, epoch, base(base64),
  journal, cabinet}`); `Store::from_snapshot()` rebuilds a memory store from it and refuses a
  snapshot that names a version without a base, as the disk path refuses a broken `CURRENT`.
- `Store::generation()` moves on every write, so a shell persists only what changed.
- `RoomLoop::open_with(cabinet, file, store, seed)` opens a room over a store a caller already
  holds (a directory is what `Room::open` keeps doing).
- `BridgeRoom::set_snapshot_sink`/`persist` hand the shell a snapshot on a pump when the store
  moved; `SnapshotSink` is the shell's half (`FnMut(&[u8])` implements it), and `pump_at` runs it
  after the transport, so a journal write and a commit are both on the next frame's store.

The web shell (`apps/pdfcraft-web`):

- `src/store.rs` — one IndexedDB database per room (`pdfcraft-room-<id>`), one record; `load()`
  reads the snapshot, `save()` writes the next one without blocking a frame, and a refused write
  is a console warning (the room keeps working in memory and a reload starts from `?file=`).
- `src/page_room.rs` — `?page-room=<id>` opens the page's own room: the stored snapshot (or, on a
  first open, `?file=<url>`) seeds `Store`, `open()` assembles `RoomLoop::open_with` →
  `BridgeRoom` → `PageReplica` and returns the document the window must open; the cabinet comes
  from the same `?cabinet=`/`#ticket=` parameters and is used by the room itself (`SinkCabinet`
  over `fetch`, increment 1.34), never by a second window-level `session_save`. No cabinet is a
  room that edits and persists but refuses a Save with the reason.
- `src/main.rs` loads the room before the app starts (an early `Wake` reads an egui context slot
  filled at the first frame), opens the room's document and hands the replica to
  `PdfCraftApp::attach_page_room`; the app attaches it to the active document on the next tick
  (increment 1.35's pending attach), so a page without `?page-room=` keeps the single-user path
  and `?room=` keeps the client path.

Tests: adapter 132/132 — `a_browser_room_reopens_from_its_snapshot_and_never_applies_a_record_twice`
(reload from the snapshot, join from the journal, commit base ahead of an untruncated journal),
`the_page_room_commits_its_replica_through_the_later_answer` (Save → `Pending` → answer → the
cabinet holds the `.pdf` of the room's replica), `the_page_room_hands_the_shell_a_snapshot_only_when_the_room_changed`;
ui-egui `it` 1748/1748 (9 ignored, `--features collab`), including
`hosted::a_page_room_rebuilt_from_its_browser_store_attaches_to_the_window`; `pdfcraft-web`
native 10/10; wasm32 check and clippy of `pdfcraft-web --features collab`.

Limits: the snapshot is the whole room (a base is a whole PDF), so the page's write is the size
of the document each time the store moved; IndexedDB has no incremental append without a worker
and a synchronous access handle, which is the next optimisation if page rooms carry big files.
The page room is one writer on one page — a second tab opening the same `?page-room=` overwrites
the snapshot rather than joining it (the room's authority for many writers stays the daemon).

### The 2026-12-13 drift

Upstream moved eight commits past the truth head: the XFA live-form work (#8835 — a field's
value, path and message charged against the live form's byte allowance, shared fields walked
once), the release profile's `codegen-units = 4` (#6034) and its two review follow-ups.
`merge-tree` answers rc 0; the automatic resolution is the one `Cargo.toml` line (`codegen-units
= 1` becomes `4` under its new comment), and the rest of the merge is the XFA crates,
`crates/engine/src/xfa.rs` and `packaging/web/package.sh`. No adapter, daemon or web path is
touched, so the conformance suite does not move; `.github` keeps origin/main and the
`83724dbd` pin stays. The upstream-ready branch merges the same truth head and ends on the same
tree, so `#9753`/`#9770` carry the drift; the gate and the heads are in `STATUS.md`.

## Increment 1.36: the page's store writes a journal, not the whole room (2026-12-14)

Increment 1.35 rewrote the room's whole portable snapshot — base bytes included — on every frame
that moved the store. For a big PDF that is megabytes per annotation. The store keeps its contract
and gains a second, incremental form:

- `store.rs` — `journal_wire_after(after)` returns the encoded records after a version,
  `journal_version()` names the position, and `from_snapshot_with_tail(snapshot, tail)` rebuilds a
  room from a snapshot plus the lines written after it. A line the snapshot already carries is
  skipped (a repeated write is harmless); a line beyond the next version is refused, because a
  hole in the journal would silently drop an accepted edit.
- `durable.rs` — `RoomPersistence` decides what a changed store needs: `Persist::Unchanged`,
  `Append(records)` or `Compact(snapshot)`. The first pump writes the snapshot, each accepted
  change appends one record, and every `COMPACT_EVERY` (32) records — or a commit, which moves the
  base — rewrites the snapshot and drops the records it now contains. `adopt` tells it the shell
  already holds the state (a reload), so the first pump does not write it again.
- `bridge.rs` — `SnapshotSink` keeps `store(snapshot)` and gains `append(version, record)` and
  `incremental()`. A sink that reports `false` (the in-memory closures of the 1.35 tests and the
  ui-egui reload case) still receives one full snapshot per changed generation, exactly as before;
  `BridgeRoom::persist` hands an incremental sink only what the plan names.
- `PageReplica::reader` — a second tab's replica: `submit`, `undo`, `redo`, `request_commit` and
  `request_publish` answer `AdapterError::ReadOnly` (refused as `forbidden` on the wire).
- `apps/pdfcraft-web/src/store.rs` — one database per room, three object stores: `room` (the
  snapshot), `journal` (one record per version, keyed by the version so a rewrite replaces it) and
  `meta` (the write lease). `save_snapshot` replaces the snapshot and clears the journal in one
  readwrite transaction; `append` writes one line and touches the lease. `claim` reads and
  conditionally writes the lease in one readwrite transaction (IndexedDB serialises those), so two
  tabs cannot both own the room; a lease nobody has touched for `LEASE_MS` is taken over (the value
  and the heartbeat are increment 1.40's `lease.rs`).
- `apps/pdfcraft-web/src/page_room.rs` — a reload reads snapshot + tail and opens
  `Store::from_snapshot_with_tail`; the claiming tab writes, a second tab opens the same state as
  `PageReplica::reader` with a `ReaderCabinet` (its Save is a `403`-shaped refusal) and never
  touches the store.

Tests: adapter 134/134 —
`the_page_room_appends_one_journal_record_per_change` (seed snapshot, then one line, not a second
snapshot), `a_page_room_compacts_its_store_every_n_changes` (cadence 2: append, compact, append;
the reloaded store stands at version 3),
`a_second_tab_reads_the_page_room_without_writing_its_store` (writer reloads from snapshot+line;
the reader serves the same document, its edits and Save are refused, and the writer's next change
still appends after the reader read). ui-egui `it` 1748/1748 (9 ignored, `--features collab`),
including `a_page_room_rebuilt_from_its_browser_store_attaches_to_the_window` unchanged; wasm32
check and clippy of `pdfcraft-web --features collab`.

Limits: the snapshot is still the whole room, so a commit rewrites the base once; the journal
lines between commits are small. A reader tab reads the state the owner stored — there is no
cross-tab transport, so it does not follow the owner's later edits live (a `BroadcastChannel`
relay is a later increment, and the daemon stays the authority for many writers). A tab that
starts as a reader stays one until it reloads, even after the owner closes (the lease is only
checked when the page opens).

Next: the pin drops to the merge commit when `craft-libs#8139`/`#8201` land; then a reader tab
that follows the owner's edits (a cross-tab relay) and the remaining accessibility note on the
remote caret.

## Increment 1.37: a reader tab follows the owner's journal (2026-12-14)

Increment 1.36 opened a second tab on the same `?page-room=` as a reader that never writes the
store, but it only read the owner's state once — the next owner edit left it stale. The reader now
follows the incremental journal the owner appends:

- `relay.rs` — `journal_change(line)` decodes one `JournalRecord` line to `(version, PdfChange)`
  with the same bounds a wire body passes. `JournalFollow::after(version)` is the reader's cursor:
  `take(lines)` skips lines at or below it (a repeated poll), applies the next versions in order,
  and refuses a line that skips one — a gap is a compaction or a commit the reader did not see, and
  applying past it would silently diverge. `RelayFeed` is the shell-to-window queue
  (`push_changes`/`drain`), an `Arc<Mutex<…>>` because the poll runs on the browser's task queue
  and the window applies on its own frame.
- `bridge.rs` — `Persist::Compact` and `SnapshotSink::store` carry the snapshot's version, so the
  shell keeps a cheap cursor marker instead of parsing the base. `PageReplica::follow(change)`
  applies a change the owner's journal carried to the reader's copy with no submission and no
  store write (`WorkerReplica::follow`); a writer answers `AdapterError::Invalid` because applying
  its own accepted change twice would double it.
- `apps/pdfcraft-web/src/store.rs` — `meta` gains a `version` key written with each snapshot;
  `BrowserStore::relay()` reads that key and the journal lines in one readonly transaction, never
  the base.
- `apps/pdfcraft-web/src/page_room.rs` — a reader starts a poll (`RELAY_POLL_MS` 400): it reads the
  owner's lines after the cursor it opened at, queues the decoded changes and wakes the frame; a
  snapshot ahead of the cursor reloads the page, the reader's only way to take a new base.
- `crates/ui-egui` — `DocView::attach_page_relay`/`page_relay`, `PdfCraftApp::attach_page_relay`
  and `page_relay_pending`; `page_room_tick` drains the feed, applies each change through
  `PageReplica::follow` and hands the window edit to `apply_remote_edit`, so a reader's document
  grows on the owner's edits without reopening.

Tests: adapter 135/135 — `a_reader_tab_follows_the_owner_journal_without_a_reload` (the reader
opens at the owner's version, two appended lines become two window edits and the third note, a
repeated poll is quiet, a skipped version is refused, the reader's own edit is still `ReadOnly`).
ui-egui `it` 1749/1749 (9 ignored, `--features collab`), the new
`a_reader_tab_follows_the_owner_journal_without_reopening` (owner and reader over one recording
store; the feed applies two changes and the reader's window shows three notes; its own edit is
refused). fmt, `metadata --locked`, clippy adapter and ui-egui `-D warnings`, wasm32 check/clippy
of `pdfcraft-web --features collab`, `xtask layers` 41 OK; the full `cargo test -p
pdfcraft-ui-egui` lib run keeps the known LibreOffice `open_worker` env red
(`pdfcraft-host-gate-env-20261211`).

Limits: the poll is a timer, not a browser channel; a reader that falls further behind than one
compaction (32 changes, or a commit) reloads instead of applying a base diff. Following keeps the
reader at the owner's version but does not move its room's own version; a reader still cannot
commit, undo or redo until it reloads and claims the store.

Next: the pin drops to the merge commit when `craft-libs#8139`/`#8201` land (both OPEN), then a
`BroadcastChannel` fast path beside the journal poll and the remaining accessibility note on the
remote caret.

## Increment 1.38: the owner's broadcast beside the reader's poll (2026-12-14)

The reader tab of 1.37 follows the owner through a 400 ms timer, so every owner edit is seen up to
a poll late. The room now also has a browser channel, and the poll stays the fallback:

- `relay.rs` — `RelayBeat { version, line }` is the message the owner posts for one appended line:
  the journal line verbatim plus the version it produced, read from the line on the way in so the
  owner cannot name a different one. `JournalFollow::beat(message)` decodes a beat and runs it
  through the very same cursor as `take`: a repeated version is quiet, a gap is refused, and a beat
  whose version is not its line's is refused — the channel is a faster way to see lines, not a
  second source of truth.
- `apps/pdfcraft-web/src/page_room.rs` — the writer's `BrowserSink::append` posts the beat on
  `BroadcastChannel("pdfcraft-relay-<room>")` after the store write; the reader subscribes with
  `onmessage`, applies each beat through its `JournalFollow` (shared with the poll behind an
  `Rc<RefCell<…>>`, since both run on the page's task) and wakes the frame. A browser without the
  channel, or a channel that fails to open, keeps the poll alone; a beat that reports a gap
  reloads, exactly as the poll does.
- The poll is unchanged (`RELAY_POLL_MS` 400): a dropped message, a reader that opened after the
  owner's change, and a compaction the beats never carried are all still recovered from the store.

Tests: adapter 136/136 — `a_broadcast_beat_reaches_the_reader_before_its_poll` drives the same two
tabs as 1.37 with the owner's line turned into the channel message: one beat carries the change
with no store read, the next line is delivered by the poll (a dropped beat), a repeated beat is
quiet, a beat that names the wrong version and a beat that skips one are both refused, and the
reader's own edit is still `ReadOnly`. ui-egui `it` 1749/1749 (9 ignored, `--features collab`) and
`pdfcraft-web` native 10/10 are unchanged — the app-side feed and the window's follow did not
move. fmt, `metadata --locked`, clippy adapter `-D warnings`, wasm32 check/clippy of
`pdfcraft-web --features collab`, `xtask layers` 41 OK; the workspace clippy keeps the known
upstream `crates/render` env red (`pdfcraft-host-gate-env-20261211`).

Limits: the channel only carries appended lines; a compaction or a commit still reaches the reader
through the poll's version check, which reloads. Two tabs on the same room in different browser
profiles are still the journal's problem, not the channel's.

Next: the pin drops to the merge commit when `craft-libs#8139`/`#8201` land (both OPEN); then the
remaining accessibility note on the remote caret.

## Increment 1.39: the remote caret has an accessible note (2026-12-14)

The caret of 1.33 was painted for sighted readers only: a one-point line on the page with the
peer's name above it, and nothing in the accessibility tree. `paint_remote` now puts every caret it
paints into that tree:

- `caret_note(name, page)` builds the phrase from the same English catalog-key style as the rest of
  the module — `"{name}'s caret on page {n}"`, so `Cy` on page 2 reads "Cy's caret on page 2".
- `caret_note_at` scopes a `Label` node over the caret's own screen rectangle (`max_rect` is the
  caret line from `PageXform`, so a zoomed or rotated page keeps the note on the line) and gives it
  the bounds through `WidgetInfo`, which is where a screen reader's reading cursor finds it. The
  node takes no click, draws nothing and is not focusable: it is read in the page's browse order,
  not inserted into the Tab path.
- The note is a plain label, not a live region. A caret moves as its owner types; a `Status` node
  would speak on every keystroke. The participant list (1.8) remains the place that announces a
  peer joining, leaving and their page.
- A caret clipped off its placed page gets no note (the same `caret_rect` guard that stops the
  paint); a single-user page has no room, so it publishes no note at all.

Tests (ui-egui lib, `--features collab`):
`a_remote_caret_carries_an_accessible_note_where_it_is_painted` (the note is a `Label` "Cy's caret
on page 1" whose rectangle starts at the caret's 70/20 point and is one text line tall; a peer
without a caret has none), `a_single_user_page_has_no_caret_note`, and
`a_caret_off_the_page_has_no_note`. The presence module is 11/11; ui-egui `it` 1749/1749 (9
ignored) and the adapter's 136/136 are unchanged. fmt, `metadata --locked`, clippy ui-egui
`--all-targets -D warnings`, wasm32 check/clippy of `pdfcraft-web --features collab`, `xtask
layers` 41 OK (gate env: `CRAFT_I18N_DIR`/`CRAFT_FONTS_DIR`, `CARGO_INCREMENTAL=0`).

Limits: the note names the peer and the page, not a text offset or a line; a reader jumps to the
caret's page through the participant row of 1.8. The peer's display name is still user text, so
the phrase is escaped by the UI only as far as any other label is.

Next: a reader tab claims the store lease when the writer's tab goes away (the lease takeover of
1.36 currently happens only when a tab opens), and the pin drops to the merge commit when
`craft-libs#8139`/`#8201` land (both OPEN).

## Increment 1.40: the room's lease passes to the tab still open (2026-12-14)

Increment 1.36 claimed the write lease once, when a tab opened: a tab that lost it stayed a reader
for as long as it was open, and a reload of the owner lost the room for one lease period because
the token was new on every page load. The record is now a claim both halves of the shell keep
asking about:

- `lease.rs` — `Lease` is the policy; only the browser store reads or writes the record. A record is
  `<token>:<milliseconds>`. `free(held, now)` is true for no record, this tab's own record (a
  reloaded owner is still the owner) and a record nobody touched for `LEASE_MS` (90 s — the tab
  that wrote it is gone); `claim` answers with the record to write, or `None` while another live tab
  holds the room. A record this build cannot read is taken rather than leaving the room writerless
  for every tab after the one that wrote it.
- `apps/pdfcraft-web/src/store.rs` — the token comes from the tab's session storage
  (`<database>-token`): per tab, survives a reload, never sent anywhere. `claim` runs the policy in
  the readwrite transaction that read the record. `save_snapshot` and `append` read the record in
  their own transaction and write only while it is free: a tab that was suspended, or whose reader
  took the room, writes nothing and reopens as a reader — the store never has two writers.
- `apps/pdfcraft-web/src/page_room.rs` — `watch_lease` asks `claim` every `LEASE_POLL_MS` (5 s). The
  writer refreshes its record; the reader takes the room the moment the record is stale. Whichever
  way the answer differs from the tab's half, the page reopens: the tab that took the lease returns
  as the room's writer, a tab that lost it returns as a reader. The room's state is the store's, so
  the reload loses no change — only this tab's scrolling and undo history.

Tests: adapter 138/138 — `a_lease_holds_the_room_for_one_live_tab_and_frees_it_when_that_tab_goes`
(the record names its millisecond, the owner keeps its own record across a reload, a fresh foreign
record refuses the room, a stale one hands it over, an empty store and a value this build did not
write are free) and `a_reader_tab_takes_the_room_when_the_writer_leaves` (the owner appends two
lines, the reader follows them, its record goes stale, the reader claims it and rebuilds as the
room's writer on the store it had followed: its edit is version 3 with no line repeated and none
skipped, and the old owner's record is refused from then on). `pdfcraft-web` native 10/10
unchanged — the store and page halves are wasm-only. fmt, `metadata --locked`, clippy adapter and
wasm32 `pdfcraft-web --features collab` `-D warnings`, `xtask layers` 41 OK.

Limits: a takeover costs a reload, and the reloaded tab drops its scroll position and undo history
(the room's version and journal are kept). The lease outlasts a hidden tab's timer — a browser
coalesces a background page's timers to about one a minute, so 90 s is longer than a hidden owner's
heartbeat — and a closed tab's room passes only after that silence. An edit typed in the first
seconds after a hidden tab wakes, while its record has already lapsed, is refused by the lease and
the tab reopens as a reader: the room keeps one writer, and that edit was never in the room. A
browser that refuses session storage gives a token per page load, so a reloaded owner waits one
lease period for the room back — the reader takeover then does it. A duplicated tab copies the
tab's session storage and therefore its token; the lease cannot tell the two apart, and the
version-keyed journal lines keep at most one line per version.

Next: the pin drops to the merge commit when `craft-libs#8139`/`#8201` land (both OPEN).

## Increment 1.41: File › Save finishes on the retry's publication (2026-12-14)

The browser run of the page's room (see `acceptance.md`) found the one place a page's Save was left
hanging. `page_room_tick` finished a queued `PageSave` only from `take_commits`, but a page's
cabinet is a `fetch`: it cannot answer inside the click. The commit lock's first answer is
`Pending`, the room retries on its 5 s cadence, and the retry's answer reaches the app as
`take_published` — a publication the window did not ask for. The Save stayed in `page_saves`, the
document stayed dirty, and the person read only "Published the room as version 1".

- `crates/ui-egui/src/app.rs` — `page_room_tick` now carries the view index with the publication
  and, for a `Committed` answer, the room's base (`Replica::base`). A publication of a view with a
  waiting `PageSave` goes to `finish_page_save`: the document is clean at exactly the base the
  cabinet took, and the notice is "Committed <name> as version <n>". A publication with no waiting
  Save keeps the old notice (a forced commit is still worth telling); a refusal is still the
  conflict surface the tick already showed.
- Test `hosted::a_page_rooms_save_finishes_when_its_cabinet_answers_on_the_retry` — a cabinet that
  answers `CabinetError::InFlight` once, as `SinkCabinet` over `FetchCabinet` does in the browser.
  Save queued, the retry publishes, and the document must be clean with the commit notice. On the
  old code the test fails after 20 s with the document still dirty; the other page-room cases (a
  synchronous cabinet, whose answer arrives through `take_commits`) pass either way.
- Scope: the socket client and the hosted room answer a Save through their own receipts
  (`take_saves`/`take_commits`) and are unchanged; the page's `fetch` is the asynchronous cabinet.

Tests: ui-egui `it` 1750/1750 (9 ignored, `--features collab`); adapter 138/138 unchanged. fmt and
`metadata --locked` clean, clippy ui-egui `--all-targets -D warnings`, `xtask layers` 41 OK.

Limits: the Save's continuation runs on the frame the retry's answer arrives, up to one 5 s cadence
after the click; the frames between keep the document dirty and the room pending, which is the
truth of it. A `409` there is the same conflict surface as any other.

Increment 1.42 (2026-12-14): a peer's participant row is a focusable list item that jumps to that peer's page on click, Enter/Space or AccessKit (labels non-selectable; the local row stays plain); see STATUS for the gate; next: the pin drop when `craft-libs#8139`/`#8201` land (both OPEN).

## Increment 1.43: the page room's two limits lifted (2026-12-15)

The page room of 1.37–1.41 had two limits left in `STATUS`'s Next: a reader that fell past a
compaction reloaded the whole browser page, and a duplicated tab copied the owner's lease token and
so both tabs read the room as their own. Both are lifted in place:

- `relay.rs` — `JournalFollow::rebase(version)` moves the reader's cursor onto the version a
  compacted store stands at; `RelayFeed::push_base(Store)` queues the rebased store for the window
  (and drops the change queue it supersedes, because the base contains it), `take_base()` hands it
  over, and `is_empty()` counts it.
- `worker_replica.rs` / `room.rs` / `control.rs` / `bridge.rs` — `PageReplica::rebase_from(store)`
  rebuilds a reader's room from the store's snapshot plus tail (`RoomLoop::rebase` replays the new
  base and journal, `Control::rebase` swaps the store, `WorkerReplica::rebase` reopens the window's
  copy) and returns the new base bytes; a writer refuses. `BridgeRoom::rebase` keeps the transport
  and re-adopts the persistence cursor.
- `crates/ui-egui/src/app.rs` / `app/reload.rs` — `page_room_tick` takes a rebased store from the
  feed, rebases the room and replaces the document in place through `reload_view` (same tab, page
  room and relay kept; the browser page does not reload).
- `apps/pdfcraft-web/src/page_room.rs` — a poll (or a beat) that sees the store past the reader's
  cursor reads the latest snapshot plus tail through `BrowserStore::load`, builds
  `Store::from_snapshot_with_tail`, pushes it as the new base and moves the cursor; only a store
  that cannot be read falls back to `reload_page`.
- `lease.rs` — `Opening { Keep, Rotate }` and `Lease::opening(twin_live)` / `Lease::renew(token)`:
  a stored token with a live twin that answers on the room's lease channel is a duplicated tab,
  which takes a fresh token and is refused the held room; a reload has no twin and keeps its token.
- `apps/pdfcraft-web/src/store.rs` — `tab_lease` probes `<database>-lease` for a stored token and
  answers probes for its own; a duplicate rotates the session token and logs honestly; the channel
  stays with the store.

Tests: adapter — `a_reader_catches_up_across_compactions_from_the_store` (two compactions, the old
cursor refuses the tail, `rebase_from` lands at version 5 with all five notes and still follows the
next line) and `a_duplicated_tab_does_not_share_the_owners_lease` (same token reads the fresh
record as `mine`; a live twin rotates and its claim is refused, a reload keeps the room); ui-egui
`it` — `a_reader_tab_catches_up_across_compactions_without_reopening` (same tab, room and feed,
document replaced in place, next line follows, writes still refused). Gate and heads in `STATUS`.

Next: the pin drops to the merge commit when `craft-libs#8139`/`#8201` land (both OPEN).
