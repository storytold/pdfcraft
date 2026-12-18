# Acceptance against `TASK.md` (2026-12-13)

Scope: the eleven acceptance criteria and the §9 test matrix of `TASK.md`, checked against the
truth head at increment 1.41 (adapter 138/138, ui-egui `it` 1750/1750 with `--features collab`);
the matrix itself was added in `b23495132`. Test
names below are in `crates/collab-adapter/src/tests.rs` unless another file is named; increment
numbers are sections of `STATUS.md`.

## Acceptance criteria

| # | Criterion | Evidence |
|---|---|---|
| 1 | Two or more clients work on one PDF | `three_clients_converge_and_a_late_joiner_catches_up` (160), `three_clients_comment_different_pages_and_converge` (498), `two_clients_converge_through_the_contract_session` (900), `two_pages_converge_through_the_bridge` (2953); inc 1.5, 2, 1.28 |
| 2 | Comments/annotations appear live | `two_clients_share_a_typed_highlight` (215), `the_host_driver_publishes_the_room_over_the_http_callback` (2806); `tests/it/room_edit.rs::a_local_edit_goes_through_the_room_and_reaches_the_other_replica` (39); inc 1, 1.22, 1.25 |
| 3 | Cursors/selections/participants are visible | `the_room_feed_carries_each_peers_page_and_selection` (976), `a_page_selection_round_trips_through_its_payload` (1034); `tests/it/presence.rs::the_comments_panel_lists_the_room` (36), `a_joined_session_fills_the_room_from_the_live_feed` (64); `paint_remote` in `crates/ui-egui/src/presence.rs` (inc 1.8, 1.9, 1.33). The remote caret is `pdf.caret` (`PageCaret`), relayed by `HostLink` and drawn by `paint_remote`: `host::tests::presence_is_relayed_without_reaching_the_room_and_leaves_with_its_peer`, `tests/it/page_client.rs::a_peers_caret_reaches_the_page_window_and_leaves_with_the_peer` (inc 1.33). |
| 4 | Structural operations serialised, pages never lost | `the_page_tree_scope_serialises_structural_changes` (927), `three_clients_follow_ordered_structural_changes_while_they_comment` (823), `a_multi_page_change_is_one_ordered_change_and_converges` (1534), `the_page_tree_remainder_converges_across_replicas` (2015); inc 1.6, 1.16, 1.18, 1.21 |
| 5 | Reconnect works | `a_reconnecting_client_catches_up_from_the_committed_base` (465), `a_reconnecting_page_catches_up_from_the_base_and_the_tail` (2994), `a_room_reopens_from_its_base_and_journal` (2127); inc 1.5, 1.20, 1.21, 1.29 |
| 6 | Per-user undo/redo | `two_clients_undo_a_deleted_comment_and_a_deleted_page` (258), `the_rooms_undo_takes_back_only_this_participants_last_edit` (1576), `the_rooms_redo_replays_the_undone_edit_and_never_a_peers` (1803); `tests/it/room_edit.rs` undo/redo cases; inc 1.16, 1.17 |
| 7 | Viewer/commenter cannot do more | `a_viewer_cannot_write` (368), `a_commenter_annotates_and_a_viewer_reads_only` (542), `roles_are_enforced_before_the_session_accepts_a_change` (942), `the_room_loop_refuses_a_role_before_the_document_changes` (2388), `a_viewer_cannot_write_through_the_page` (3038); inc 1.5, 2, 1.12, 1.21, 1.29 |
| 8 | Commit creates a new version; the original survives | `the_callback_carries_the_bytes_and_the_expected_etag` (1141), `accepted_commits_advance_the_version_and_the_expected_etag` (1180), `a_resolution_names_the_cabinets_copy_and_the_next_commit_replaces_it` (2287), `a_commit_produces_a_readable_pdf` (355); `Store` writes `CURRENT` + `versions/<N>/file.pdf` and the cabinet keeps prior versions (inc 1.20, 1.21) |
| 9 | Single-user mode intact; feature flagged | `collab = []` off by default (`crates/ui-egui/Cargo.toml:17`), pass-through in `apps/pdfcraft`/`apps/pdfcraft-web`; `tests/it/presence.rs::a_single_user_document_shows_no_participants` (29), `tests/it/hosted.rs::a_window_without_a_room_stays_single_user` (212), `tests/it/room_edit.rs::a_document_without_a_room_keeps_the_single_user_edit_path` (113) |
| 10 | RFC, protocol, tests, documentation | RFC-0020 adopted; `docs/collab/adapters.md`, `docs/collab/STATUS.md`, this matrix; adapter 138/138 and ui-egui `it` 1750/1750 |
| 11 | PR in `storytold/pdfcraft` | `storytold/pdfcraft#9753` (adapter/room/control plane) and `#9770` (house-rules `AGENTS.md` sync), both OPEN and MERGEABLE for the truth head; fork PR `copoka/pdfcraft#2` mirrors it |

## §9 test matrix

| §9 bullet | Evidence |
|---|---|
| unit: operations, convergence, per-user undo | `three_clients_converge_and_a_late_joiner_catches_up` (160), `an_edit_undoes_through_its_inverse` (737), `the_rooms_undo_takes_back_only_this_participants_last_edit` (1576) |
| 2–3 clients comment different pages | `three_clients_comment_different_pages_and_converge` (498) |
| one thread/annotation conflict | `a_reply_to_a_comment_that_is_gone_is_refused` (403), `two_clients_editing_one_comment_body_converge_through_texts` (702) |
| structural operations with active participants | `three_clients_follow_ordered_structural_changes_while_they_comment` (823) |
| reconnect and catch-up | `a_reconnecting_client_catches_up_from_the_committed_base` (465), `a_reconnecting_page_catches_up_from_the_base_and_the_tail` (2994) |
| roles: viewer/commenter limited | `a_commenter_annotates_and_a_viewer_reads_only` (542), `a_viewer_cannot_write` (368) |
| forms and field values | `a_field_value_is_a_whole_string_merge` (454), `a_field_value_is_a_resolved_whole_string_write` (622), `a_field_value_merges_through_texts_whatever_the_order` (651) |
| encrypted PDF: correct refusal | `an_encrypted_document_is_refused_before_it_opens` (582) |
| commit opens; links/bookmarks intact | `a_commit_produces_a_readable_pdf` (355), `a_commit_keeps_links_and_bookmarks` (871). The round-trip goes through the engine's `Session`; an automated open in Adobe/Chrome/LibreOffice is not part of the suite |
| large PDF (500+ pages) | `a_large_document_edits_and_commits` (594), 600 pages |

## Outside this acceptance

- The standalone daemon (`apps/pdfcraft-collab-server`, package
  `pdfcraft-collab-daemon`) landed in the truth as increment 1.30: a thin
  TLS/WebSocket shell over the adapter's `RoomLoop`/`HostDriver`, with the
  cabinet ticket, healthcheck, metrics, limits and the control plane
  (create/resolve/revoke). Its 23 cases cover recovery and a version conflict;
  the PR is separate from `#9753`.
- The page's WebSocket client is `apps/pdfcraft-web/src/room.rs` (increment
  1.31) over `ClientRoom` (1.32), and its cabinet over `fetch` is
  `apps/pdfcraft-web/src/cabinet.rs` (1.34); the page's own room (1.35–1.41) is
  the browser half this matrix has no headless UI case for — its browser run is
  the next section.

## Browser run of the page's room (2026-12-14)

Two tabs on one `?page-room=` in headless Chromium (`chromium-1255`) against the head's own wasm
bundle (`apps/pdfcraft-web` built with `data-cargo-features="collab"`, a mock cabinet on loopback,
a two-page fixture): the lease record and its 5 s heartbeat, a reader that writes nothing, three
edits relayed with one beat per journal line, a tab with `BroadcastChannel` removed following by the
journal poll alone, a commit round-trip (`fileId`, `expectedVersion=e0`, a `%PDF-` base, the store
compacted to the room's version), and the lease takeover 90 s after the writer tab closed with the
survivor writing the room's next line. The run found File › Save leaving the document dirty after
the retry's publication; fixed in increment 1.41. Harness, fixture and transcript:
`.craft/artifacts/20261214/pdfcraft-browser-acceptance/`.
