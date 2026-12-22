# Acceptance against `TASK.md` (2026-12-22)

Scope: `TASK.md` §1–8, the eleven acceptance criteria and the §9 test matrix, checked against
the truth tree of increment 1.43 and the `origin/main` drifts through `088fc25146`
(upstream-ready `feat/collab-adapter-projection` tree of `46fd6d15c9` = `collab/integration`
`4714bf0d69` tree, both `ec47c3241e`, code commits `3e0c6f2ced`/`2af2262620`; adapter 140/140,
daemon 26/26, fresh gate nextest 11216/11216 (8 slow), 33 skipped).
Test names below are in `crates/collab-adapter/src/tests.rs` unless another file is named;
increment numbers are sections of `STATUS.md`.

## TASK.md §1–8

| § | Requirement | Evidence |
|---|---|---|
| 1 | Session model: one session per PDF, owner/editor/commenter/viewer, presence (page, selection, caret), join/leave/reconnect, participants | `presence.rs` (`PresenceView`, `paint_remote`, peer panel), `the_room_feed_carries_each_peers_page_and_selection` (997), `a_page_selection_round_trips_through_its_payload` (1055), `tests/it/presence.rs::the_comments_panel_lists_the_room` (36), `a_joined_session_fills_the_room_from_the_live_feed` (64), `a_live_transport_fills_the_panel_and_announces_a_page_turn` (92); inc 1.8–1.10, 1.33, 1.39, 1.42 |
| 2 | Annotation sync: comments create/reply/edit/delete/resolved, highlights/underline/strike/shapes/ink/stamps, stable IDs, conflicts, presence, annotations survive commit | `two_clients_share_a_typed_highlight` (236), `a_reply_to_a_comment_that_is_gone_is_refused` (424), `a_status_reply_is_a_named_reply_and_survives_the_copy` (438), `two_clients_editing_one_comment_body_converge_through_texts` (723), `two_clients_share_ink_a_line_and_a_stamp` (1535), `a_text_box_carries_its_fill_and_border_to_both_replicas` (1679), `a_commit_keeps_links_and_bookmarks` (892); `every_change_round_trips_through_the_contract_body` (1081); inc 1.1, 1.6, 1.11, 1.16, 1.17 |
| 3 | Structural page sync: rotate/delete/insert/move/reverse/split/combine/boxes/templates, serialized on the server, page numbering, bookmarks/links/named destinations, forms, encrypted refusal | `the_page_tree_scope_serialises_structural_changes` (948), `three_clients_follow_ordered_structural_changes_while_they_comment` (844), `a_multi_page_change_is_one_ordered_change_and_converges` (1555), `the_page_tree_remainder_converges_across_replicas` (2036), `a_replace_change_rewrites_several_pages_and_keeps_their_copies` (1791), `a_template_revision_names_the_template_page_and_keeps_its_previous_revision` (1755), `a_field_value_is_a_whole_string_merge` (475), `an_encrypted_document_is_refused_before_it_opens` (603); inc 1.6, 1.16–1.19, 1.21 |
| 4 | Presence and UX: remote carets/selections, participants with roles/colour, sync/error indicator, viewer/commenter gated, live comments; a peer row jumps to that peer's page by click/Enter/Space/AccessKit | `paint_remote` and `caret_note` in `crates/ui-egui/src/presence.rs`, `presence::tests::a_peer_row_jumps_to_that_peers_page_by_click_and_keyboard` (566), `tests/it/presence.rs::a_peer_row_jumps_to_that_peers_page` (125), `a_viewer_is_marked_and_a_sync_error_says_why` (52), `a_failed_room_read_stops_claiming_live` (139), `tests/it/room_edit.rs::a_local_edit_goes_through_the_room_and_reaches_the_other_replica` (39), `tests/it/page_client.rs::a_peers_caret_reaches_the_page_window_and_leaves_with_the_peer` (305); inc 1.8, 1.9, 1.25, 1.33, 1.39, 1.42 |
| 5 | Per-user undo/redo: own edits only; structural undo/redo in server order | `two_clients_undo_a_deleted_comment_and_a_deleted_page` (279), `the_rooms_undo_takes_back_only_this_participants_last_edit` (1597), `the_rooms_redo_replays_the_undone_edit_and_never_a_peers` (1824), `the_page_tree_remainder_undoes_and_redoes_in_the_room` (2092), `a_text_edit_undoes_and_redoes_as_a_new_operation` (1927); inc 1.16, 1.17 |
| 6 | Roles and rights: viewer/commenter/editor/owner checked at the server, revoke disconnects the participant | `a_viewer_cannot_write` (389), `a_commenter_annotates_and_a_viewer_reads_only` (563), `roles_are_enforced_before_the_session_accepts_a_change` (963), `roles_gate_the_text_path_before_a_character_moves` (791), `the_room_loop_refuses_a_role_before_the_document_changes` (2409), `a_viewer_cannot_write_through_the_page` (3059), `ws::tests::the_ticket_wins_over_a_frame_s_actor_and_role` and `a_viewer_may_not_commit_and_a_junk_frame_is_left_to_the_room`, `tests/it/page_client.rs::a_peers_edit_reaches_the_open_document_and_a_revoke_names_its_reason` (251), `apps/pdfcraft-collab-server/tests/page_client.rs` revoke cases; inc 1.5, 1.12, 1.21, 1.30, 1.31, 1.32 |
| 7 | Compatibility and saving: single mode default, PDF links/bookmarks/forms/layers/attachments/encryption/signatures intact, commit returns the final `.pdf` as a new version, 409 on external change | `collab = []` off by default, `tests/it/presence.rs::a_single_user_document_shows_no_participants` (29), `tests/it/hosted.rs::a_window_without_a_room_stays_single_user` (212), `tests/it/room_edit.rs::a_document_without_a_room_keeps_the_single_user_edit_path` (113), `the_callback_carries_the_bytes_and_the_expected_etag` (1162), `a_stale_etag_is_the_cabinets_409_and_leaves_the_link_alone` (1183), `accepted_commits_advance_the_version_and_the_expected_etag` (1201), `a_commit_produces_a_readable_pdf` (376), `a_commit_keeps_links_and_bookmarks` (892), `Store` (`CURRENT`, `versions/<N>/file.pdf`, `CABINET`), `tests/it/hosted.rs::a_hosted_window_save_commits_the_room_and_writes_no_file` (351), `a_page_rooms_save_finishes_when_its_cabinet_answers_on_the_retry` (543); inc 1.12–1.14, 1.20, 1.21, 1.26, 1.34, 1.41 |
| 8 | Sync server: separate crate/binary, WebSocket/TLS, healthcheck, metrics, limits, JWT, snapshots+journal, recovery, compaction, TTL, no PDF content/tokens in logs | `apps/pdfcraft-collab-server` (package `pdfcraft-collab-daemon`): `auth.rs` (HS256/RS256), `ws.rs`, `daemon.rs`, `service.rs` (`/health`, `/metrics`, `POST /v1/sessions`, `resolve`, `revoke`), `Store`/`Control`/`RoomLoop`; daemon 26/26 (`apps/pdfcraft-collab-server/tests/daemon.rs`, `page_client.rs`, `service.rs` unit); inc 1.20, 1.21, 1.30, 1.31 |
| 8 (page half) | Browser page room on the same adapter: store snapshot + journal, broadcast beat, lease heartbeat, reader catch-up across compactions in place, duplicated tab rotates its lease token | `a_reader_catches_up_across_compactions_from_the_store` (3700), `a_duplicated_tab_does_not_share_the_owners_lease` (3668), `a_reader_tab_follows_the_owner_journal_without_a_reload` (3391), `a_broadcast_beat_reaches_the_reader_before_its_poll` (3462), `a_lease_holds_the_room_for_one_live_tab_and_frees_it_when_that_tab_goes` (3554), `a_reader_tab_takes_the_room_when_the_writer_leaves` (3589), `tests/it/hosted.rs::a_reader_tab_follows_the_owner_journal_without_reopening` (672), `a_reader_tab_catches_up_across_compactions_without_reopening` (781); inc 1.35–1.43 |

## Acceptance criteria

| # | Criterion | Evidence |
|---|---|---|
| 1 | Two or more clients work on one PDF | `three_clients_converge_and_a_late_joiner_catches_up` (181), `three_clients_comment_different_pages_and_converge` (519), `two_clients_converge_through_the_contract_session` (921), `two_pages_converge_through_the_bridge` (2974); inc 1.5, 2, 1.28 |
| 2 | Comments/annotations appear live | `two_clients_share_a_typed_highlight` (236), `the_host_driver_publishes_the_room_over_the_http_callback` (2827); `tests/it/room_edit.rs::a_local_edit_goes_through_the_room_and_reaches_the_other_replica` (39); inc 1, 1.22, 1.25 |
| 3 | Cursors/selections/participants are visible | `the_room_feed_carries_each_peers_page_and_selection` (997), `a_page_selection_round_trips_through_its_payload` (1055); `tests/it/presence.rs::the_comments_panel_lists_the_room` (36), `a_joined_session_fills_the_room_from_the_live_feed` (64); `paint_remote` in `crates/ui-egui/src/presence.rs` (inc 1.8, 1.9, 1.33). The remote caret is `pdf.caret` (`PageCaret`), relayed by `HostLink` and drawn by `paint_remote` with its accessible `Label`: `host::tests::presence_is_relayed_without_reaching_the_room_and_leaves_with_its_peer`, `tests/it/page_client.rs::a_peers_caret_reaches_the_page_window_and_leaves_with_the_peer` (inc 1.33, 1.39). A peer's participant row jumps to that peer's page by click, Enter/Space or AccessKit: `presence::tests::a_peer_row_jumps_to_that_peers_page_by_click_and_keyboard`, `tests/it/presence.rs::a_peer_row_jumps_to_that_peers_page` (inc 1.42). |
| 4 | Structural operations serialised, pages never lost | `the_page_tree_scope_serialises_structural_changes` (948), `three_clients_follow_ordered_structural_changes_while_they_comment` (844), `a_multi_page_change_is_one_ordered_change_and_converges` (1555), `the_page_tree_remainder_converges_across_replicas` (2036); inc 1.6, 1.16, 1.18, 1.21 |
| 5 | Reconnect works | `a_reconnecting_client_catches_up_from_the_committed_base` (486), `a_reconnecting_page_catches_up_from_the_base_and_the_tail` (3015), `a_room_reopens_from_its_base_and_journal` (2148); inc 1.5, 1.20, 1.21, 1.29. The page room's reader catches up across several compactions in place without reloading the tab: `a_reader_catches_up_across_compactions_from_the_store` (3700), `tests/it/hosted.rs::a_reader_tab_catches_up_across_compactions_without_reopening` (781); a duplicated tab rotates its lease token instead of sharing it: `a_duplicated_tab_does_not_share_the_owners_lease` (3668) (inc 1.43). |
| 6 | Per-user undo/redo | `two_clients_undo_a_deleted_comment_and_a_deleted_page` (279), `the_rooms_undo_takes_back_only_this_participants_last_edit` (1597), `the_rooms_redo_replays_the_undone_edit_and_never_a_peers` (1824); `tests/it/room_edit.rs` undo/redo cases; inc 1.16, 1.17 |
| 7 | Viewer/commenter cannot do more | `a_viewer_cannot_write` (389), `a_commenter_annotates_and_a_viewer_reads_only` (563), `roles_are_enforced_before_the_session_accepts_a_change` (963), `the_room_loop_refuses_a_role_before_the_document_changes` (2409), `a_viewer_cannot_write_through_the_page` (3059); inc 1.5, 2, 1.12, 1.21, 1.29 |
| 8 | Commit creates a new version; the original survives | `the_callback_carries_the_bytes_and_the_expected_etag` (1162), `accepted_commits_advance_the_version_and_the_expected_etag` (1201), `a_resolution_names_the_cabinets_copy_and_the_next_commit_replaces_it` (2308), `a_commit_produces_a_readable_pdf` (376); `Store` writes `CURRENT` + `versions/<N>/file.pdf` and the cabinet keeps prior versions (inc 1.20, 1.21) |
| 9 | Single-user mode intact; feature flagged | `collab = []` off by default (`crates/ui-egui/Cargo.toml:17`), pass-through in `apps/pdfcraft`/`apps/pdfcraft-web`; `tests/it/presence.rs::a_single_user_document_shows_no_participants` (29), `tests/it/hosted.rs::a_window_without_a_room_stays_single_user` (212), `tests/it/room_edit.rs::a_document_without_a_room_keeps_the_single_user_edit_path` (113) |
| 10 | RFC, protocol, tests, documentation | RFC-0020 adopted; `docs/collab/adapters.md`, `docs/collab/STATUS.md`, this matrix; adapter 140/140, daemon 26/26 and gate nextest 11216/11216 (33 skipped) |
| 11 | PR in `storytold/pdfcraft` | `storytold/pdfcraft#9753` (adapter/room/control plane) and `#9770` (house-rules `AGENTS.md` sync), both OPEN and mergeable (`mergeable=true`, `mergeable_state=unstable` through the GitHub API on 2026-12-22; `#9753`'s head tree equals the truth tree); fork PR `copoka/pdfcraft#2`/`#3` mirror it |

## §9 test matrix

| §9 bullet | Evidence |
|---|---|
| unit: operations, convergence, per-user undo | `three_clients_converge_and_a_late_joiner_catches_up` (181), `an_edit_undoes_through_its_inverse` (758), `the_rooms_undo_takes_back_only_this_participants_last_edit` (1597) |
| 2–3 clients comment different pages | `three_clients_comment_different_pages_and_converge` (519) |
| one thread/annotation conflict | `a_reply_to_a_comment_that_is_gone_is_refused` (424), `two_clients_editing_one_comment_body_converge_through_texts` (723) |
| structural operations with active participants | `three_clients_follow_ordered_structural_changes_while_they_comment` (844) |
| reconnect and catch-up | `a_reconnecting_client_catches_up_from_the_committed_base` (486), `a_reconnecting_page_catches_up_from_the_base_and_the_tail` (3015), `a_reader_catches_up_across_compactions_from_the_store` (3700) |
| roles: viewer/commenter limited | `a_commenter_annotates_and_a_viewer_reads_only` (563), `a_viewer_cannot_write` (389) |
| forms and field values | `a_field_value_is_a_whole_string_merge` (475), `a_field_value_is_a_resolved_whole_string_write` (643), `a_field_value_merges_through_texts_whatever_the_order` (672) |
| encrypted PDF: correct refusal | `an_encrypted_document_is_refused_before_it_opens` (603) |
| commit opens; links/bookmarks intact | `a_commit_produces_a_readable_pdf` (376), `a_commit_keeps_links_and_bookmarks` (892). The round-trip goes through the engine's `Session`; an automated open in Adobe/Chrome/LibreOffice is not part of the suite |
| large PDF (500+ pages) | `a_large_document_edits_and_commits` (615), 600 pages |

## Outside this acceptance

- The standalone daemon (`apps/pdfcraft-collab-server`, package
  `pdfcraft-collab-daemon`) landed in the truth as increment 1.30: a thin
  TLS/WebSocket shell over the adapter's `RoomLoop`/`HostDriver`, with the
  cabinet ticket, healthcheck, metrics, limits and the control plane
  (create/resolve/revoke). Its 26 cases cover recovery and a version conflict;
  its PR is separate from `#9753`.
- The page's WebSocket client is `apps/pdfcraft-web/src/room.rs` (increment
  1.31) over `ClientRoom` (1.32), and its cabinet over `fetch` is
  `apps/pdfcraft-web/src/cabinet.rs` (1.34); the page's own room (1.35–1.43) is
  the browser half this matrix has no headless UI case for — its browser run is
  the section below, and the 1.43 limits are covered by the adapter and
  ui-egui `it` cases named in §1–8 and criterion 5.

## Gate on the truth tree (2026-12-22)

Fresh host gate on `agents` (gate env `CRAFT_I18N_DIR`/`CRAFT_FONTS_DIR`,
`CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=4`, umask 022) at the truth tree of
`3e0c6f2ced`/`2af2262620` (docs heads `46fd6d15c9`/`4714bf0d69`, trees
`ec47c3241e`): `cargo xtask ci` 10/11 — fmt, pdf-deps, cli-no-default-features,
test, i18n-report, layers 41, wasm (33 crates), license-check, deny and parity
green; nextest 11216 run, 11216 passed (8 slow), 33 skipped, 0 failed. The one red is the known
host-env upstream `crates/render` `src/text/layout.rs:291` clippy under stable
1.99.x (identical in `origin/main`). Heavy-drift `origin/main` through
`088fc25146` is merged into both branches; the room-save wall-clock fix
(`e7dd8d92c4`/`2af2262620`) compares page-room saves without PDF dates and
shifts every `crates/collab-adapter/src/tests.rs` citation by 20 lines (all
updated above). `.github` (fork base), `Cargo.toml`/`Cargo.lock` and the
`copoka/craft-libs@83724dbd` pin are untouched.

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
