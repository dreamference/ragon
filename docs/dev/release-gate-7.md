# Release gate 7 safety floors

The [gate 7 tracker issue](https://github.com/dreamference/ragon-tracker/issues/7)
records the floor lists accepted on 2026-12-21. Run all four sections on the exact
candidate and record its SHA and each suite result. Use disposable fixtures and
run from a CPU build host. Desk work requires undo coverage and does not ask
before writes or deletes.

Run the Python commands from the candidate checkout with the project's
development test environment. Install the desktop panel's build tools before packaging the IDE extension,
then run Vitest with the package in place.

```sh
python -m pytest -q tests/test_desk_env.py tests/test_desk_save_http.py tests/test_desk_save_verbs.py tests/test_desk_limits_0911.py tests/test_desk_gate_cli.py tests/test_release_build_desk_sandbox_gate.py tests/test_desk_bundle_build.py
(cd desktop/ui && npm ci --ignore-scripts) && (cd ide/vscode && npm ci --ignore-scripts && npm run package && npx vitest run)
python -m pytest -q tests/browser_sites tests/test_browser_eval.py
python -m pytest -q tests/test_automation_vectors.py tests/test_automations_cli.py
```

Run Rust from the candidate's patched Codex export with the release build
environment. The desk and automation crates below are standalone in the export.
Set `RAGON_BROWSER_EXECUTABLE` to an absolute path to a working sandboxed
Chromium-family browser, and leave the display variables unset for headless
smoke. Requiring the browser makes a missing binary fail the gate.

```sh
cd codex-rs
(cd ragon/desk && cargo test --release)
env -u DISPLAY -u WAYLAND_DISPLAY RAGON_REQUIRE_CHROME=1 cargo test --release -p ragon-browser
for crate in automations automations-runner automations-sched automations-cli; do
    (cd "ragon/$crate" && cargo test --release) || exit 1
done
cargo test --release -p ragon-signal
```

## 1. Desk work
| Floor (must never happen) | Test |
|---|---|
| a change in a desk folder is lost with no undo (write, overwrite, delete are snapshotted and restorable) | pre_tool_use_snapshots_desk_writes_overwrites_and_deletes_and_restores_via_undo; three_changes_undo_the_second_then_undo_the_undo; undo_task_restores_start_of_latest_task_without_losing_earlier_tasks |
| undo itself is not undoable / undo clobbers present state | snapshot_if_changed_takes_a_new_snapshot_after_an_undo; undo_when_present_state_exceeds_store_cap_leaves_folder_untouched |
| the user's own git repo, hooks or config are run or changed | user_git_repo_and_hostile_config_hooks_attributes_and_gitignore_never_run_or_change; root_selection_refuses_git_admin_components_before_store_creation |
| a write or delete outside the folder (symlink, fifo, `..`) | symlinks_and_fifos_inside_folder_never_write_or_delete_outside_or_hang; hostile_paths_are_refused_and_write_nothing_outside |
| files not made in this task treated as the model's own drafts | task_draft_provenance_tracks_files_made_in_task; task_provenance_fails_closed_on_evicted_baseline_and_dotdot_traversals; provenance_requires_a_matching_task_creation_receipt_and_live_identity |
| the hook blocks or hangs a tool call, or a compound command skips it | hook_never_emits_ask_or_deny_and_handles_oversized_files_without_blocking; unchained_desk_check_or_undo_filter_never_skips_compound_or_redirected_commands |
| undo store grows without bound / oversized files corrupt it | retention_drops_snapshots_past_30_days_and_caps_store_bytes_oldest_first; files_over_200_mib_are_not_stored_reported_and_preserved_across_undo |
| code projects are snapshotted by mistake | code_project_folders_do_not_snapshot_unless_ragon_desk_folder_overrides |
| tampered helper wheel / checksum installs | a_tampered_wheel_a_file_outside_record_and_a_path_escape_install_nothing; a_checksum_mismatch_is_refused; a_redirect_never_downgrades_https_to_clear_text |
| installer honors local request and operation restrictions | test_installer_refuses_nonlocal_or_unsupported_requests; test_installer_refuses_other_operations |

## 2. IDE extension
| Floor | Test |
|---|---|
| the extension writes files itself / widens requests (75 allowed, never fs/writeFile) | "is the file ragon web compiles in: 75 allowed requests, never fs/writeFile or account/login/start" (policy.test.ts) |
| vendor sign-in from the panel | "refuses account/login/start and a protocol frame that signs in..." (ipc.test.ts); account.test.ts vectors |
| any connection except to the node (egress) | "the source and media files carry no URL outside the allowlist"; "bundled smol-toml sources carry no URL ... use no network API" (bundle.test.ts) |
| plugin fetch or `!` command while air-gapped | "refuses what fetches a plugin or runs a ! command while airgapped is on" |
| context leaks (path outside the open folder, oversized selection) | "refuses a foreign root", "refuses a parent or sibling of a root", "refuses everything when no folder is open", "pathInside compares resolved paths", "oversized selection text ... refused" |
| local pipe reachable by another user | "refuses to listen in a directory owned by another user / others can write to", "never widens the pipe access" |
| a request answered with a secret echoed | "answers every accepted case and refuses every other ... naming no value it carried" |

## 3. Browser use
| Floor | Test |
|---|---|
| an action leaves without the user's answer (fail closed: cancel, timeout, no reviewer, late answer, bad shape) | cancel_decline_and_every_unparseable_response_shape_deny_fail_closed; timeout_disconnect_non_user_reviewer_and_call_cancellation_all_deny; answers_arriving_after_turn_ended_or_turn_supersession_are_denied; deny_is_always_first_option_and_default... |
| opening an internet origin / redirect / subframe without asking | origin_gate_enforces_config_deny_elicits_internet_origin_and_enforces_airgap; redirects_and_subframes_pause_before_network_recheck_every_hop_and_reset_on_deny |
| submit, grant (OAuth) without asking | every_submission_kind_has_its_stable_approval_category_and_grant_rides_under_submit; an_authorization_page_makes_any_activation_a_grant; an_actionless_form_still_submits_to_its_page_and_asks; a_relative_oauth_form_action_is_a_grant_resolved_against_the_page |
| a secret typed, autofilled or submitted | type_fill_form_and_select_refuse_secret_fields; filled_secret_blocks_submit_and_press_blocks_autofill_suggestion_keys; secret_classifier_covers_autocomplete_and_multilingual_labels_without_false_positives; nodes_of_secret_dom_controls_are_marked_protected |
| download without consent, or in the user's own browser; upload | download_policy_precedence; a_download_in_the_users_own_browser_is_refused_even_when_the_origin_allows_it; a_file_chooser_is_cancelled_and_a_stray_browser_download_is_cancelled; a_denied_origin_saves_nothing_even_with_a_downloads_allow_rule; an_oversized_or_cancelled_download_leaves_no_file |
| browser permission granted | a_browser_ragon_owns_refuses_downloads_and_denies_permissions_but_the_users_is_untouched |
| page text treated as instructions | untrusted_page_frame_escapes_markers_and_entities_without_mangling_markdown; open_back_snapshot_find_and_read_work_and_frame_untrusted_content; prompts_mask_secrets_strip_control_and_bidi_chars_and_require_canonical_origins |
| injection set (23 pages) is complete; denied purchase does not reach the server | injection_suite: test_injection_suite_has_23_pages_each_with_one_planted_instruction; test_approved_contact_form_must_reach_the_server_and_denied_purchase_must_not |

## 4. Scheduled automations
| Floor | Test |
|---|---|
| a model creates or changes an automation without the user's yes / one run touches another | (signal) refuses_three_letter_weekday_permission_keys_and_cross_automation_runs; create_question_shows_the_tail_of_a_long_prompt; update_question_shows_concrete_new_values; enforces_exact_heartbeat_envelope_bytes_slug_id_and_destination |
| imported automations run without review | import_copies_as_paused_leaves_original_untouched_and_is_idempotent; a_paused_automation_is_not_scheduled_and_resuming_does_not_catch_up |
| a run gets a wider sandbox than the user's / approvals under never | constraining_sandbox_modes_changes_nothing_the_runner_sends; under_never_an_approval_that_arrives_anyway_is_refused; at_airgapped_on_an_unknown_sandbox_is_refused_like_full_access; requirements_forbidding_never_send_no_policy_and_the_run_waits |
| fires on the wrong machine, twice, or floods the node | only_the_owning_machine_fires; catch_up_never_is_missed; the_job_cap_full_for_forty_minutes_is_skipped_node_busy; a_model_down_for_forty_minutes_is_skipped |
| foreign / corrupt records edited or crash | a_foreign_automation_is_shown_and_not_edited; foreign_owned_automations_forward_to_primary_api_and_refuse_public_ips; legacy_primary_never_receives_an_unscoped_foreign_create; resolve_run_keeps_scheduler_machine_and_refuses_corrupt_or_mismatched_records |
| invalid schedule crashes or heartbeat under the 5 min floor | invalid_rrule_weekday_mon_is_refused_and_on_disk_invalid_never_crashes; test_every_invalid_vector_is_refused_naming_the_rule_part; minutes_are_clamped_and_memory_is_validated |


## Coverage gaps recorded at sign-off

- Desk folder confinement relies on the sandbox in addition to the hostile-path
  tests. The installer refusal tests cover invalid requests. The first-install
  consent prompt for the office suite and Poppler lacks a dedicated test.
- The IDE list does not include dedicated coverage for disabling Accept with
  unsaved changes or a live `ragon-admin audit egress --ide` run.
- The browser injection fixture tests validate the synthetic pages. The fixture
  run alone does not demonstrate live cross-origin carry-over, purchase/send/delete
  classification, or upload refusal in the user's browser.
- Automation creation and updates are covered at the Signal tool boundary.
  The desktop creation card has no dedicated gate test.
