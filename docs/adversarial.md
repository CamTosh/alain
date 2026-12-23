# Adversarial evidence scenarios

These are release gates, not demos. Each scenario forces Alain to admit a
limit: an unknown, a lexical name match, or an inferred link. Run them with:

```bash
cargo test -p alain-engine --test adversarial
```

| # | Scenario | What Alain must say | Test |
|---|---|---|---|
| 1 | Two modules declare `getUser` | Two confirmed definitions; every reference remains lexical; same-name sites are shared | `same_named_declarations_are_lexical_collisions_not_resolved_edges` |
| 2 | A name appears only in a comment/string | The site is lexical and still classified comment/string | `comment_and_string_hits_remain_lexical` |
| 3 | A high-scoring task match | The task match is inferred, even at a high relevance score | `high_relevance_task_matches_are_still_inferred` |
| 4 | A raw unified diff overlaps a declaration | The item is lexical diff evidence, not a semantic change | `raw_diff_overlap_is_lexical_evidence` |
| 5 | A changed file has no parser | The file is in `unparsed_changed_files`; evidence has unknown coverage | `an_unparsed_changed_file_is_explicit_unknown_coverage` |
| 6 | A PR comes from a squash subject | The PR link is inferred; it is not GitHub confirmation | `a_pr_inferred_from_a_commit_subject_is_inferred` |
| 7 | No history index exists | `history_index_used=false` and a rebuild instruction/note | `no_history_index_is_explicitly_reported` |
| 8 | The history index is unreadable/old | It is not silently treated as current | `an_unreadable_history_index_is_not_silently_treated_as_current` |
| 9 | No CODEOWNERS file | Ownership policy is unknown, not empty-but-confirmed | `missing_codeowners_is_unknown_ownership` |
| 10 | A path has no git history | Historical authorship is unknown | `a_path_with_no_git_history_has_unknown_authorship` |
| 11 | A symbol does not exist | No definitions, no fabricated references, an explicit error from `why` | `missing_symbol_does_not_fabricate_a_definition` |
| 12 | A confirmed declaration has no callers | Confirmed definition, zero known code references, no consumers | `a_confirmed_definition_can_have_no_known_callers` |
| 13 | A condition change inside a function | The enclosing function is still a changed symbol; condition detail is additive and does not invent a condition symbol | `two_identical_conditions_are_not_merged_into_a_condition_entity` |
| 14 | Two identical conditions in different branches | One edit in one branch produces one `conditions` modify with that branch path; the other condition is not merged or relabelled | `two_identical_conditions_are_distinct_branch_entities` |
| 15 | A condition inserted above others | Only the new condition is `add`; later conditions keep their identity | `condition_insertion_above_does_not_relabel_later_conditions` |
| 16 | A condition moved to another function | The move is `inferred`, not `confirmed` | `a_condition_move_is_inferred_not_confirmed` |
| 17 | Duplicate candidates for a condition identity | The delta is explicitly `ambiguous` and its evidence is `unknown` | `an_ambiguous_condition_change_is_unknown` |
| 18 | Conditions in a language without an extractor | `condition_coverage.files_unsupported` is explicit; the context coverage note says the file was not scanned; evidence includes `unknown` | `unsupported_language_conditions_are_explicit_unknown_coverage` |

The table also encodes a product rule: relevance and evidence are independent.
A lexical call site can be ranked first; an inferred task match can be highly
relevant; a confirmed definition can have no known usage. The ranking score is
never evidence, and evidence never changes because an item scores well.
| 19 | Two same-text conditions in a history | They are two condition histories, not one merged timeline | `identical_conditions_in_different_branches_are_two_histories` |
| 20 | A condition inserted above others | Later conditions keep their history; the inserted condition gets its own introduction | `inserting_a_condition_above_does_not_relabel_later_history` |
| 21 | A condition moved between functions | The chain survives and the move is `inferred` | `a_moved_condition_keeps_its_history_and_is_inferred` |
| 22 | A merge commit | It is skipped semantically; the branch commit owns the change once | `merge_commits_are_not_semantically_counted_twice` |
| 23 | No history index | `when` returns an actionable error, not an invented answer | `no_history_index_is_an_actionable_error` |
| 24 | An unreadable/old semantic cache | It is reported as rebuilt and not silently treated as current | `an_unreadable_semantic_cache_is_reported_and_rebuilt` |
| 25 | No PR metadata | The PR link is absent and coverage says so | `missing_pr_metadata_is_unknown_not_invented` |
| 26 | Conditions in an unsupported language | Condition coverage is explicitly unsupported; symbol history still works | `unsupported_condition_languages_are_explicit_unknown_coverage` |
| 27 | A squash-style commit | It is compared by tree content and links an inferred PR | `a_squash_style_commit_links_an_inferred_pull_request` |
| 28 | Field add, type change and rename | One field chain links all three; introduction is the add | `field_history_follows_add_type_change_and_rename` |
| 29 | No path without `--all` | Only cached commits are searched; coverage states the partial scope | `no_path_only_searches_the_cache_unless_all_is_requested` |
| 30 | A shallow clone | Introductions at the shallow edge are `unknown`, with a shallow-history note | `shallow_history_marks_introduction_unknown` |
| 31 | A commit with more changed conditions than the per-commit cache cap | Coverage counts the truncated commit and says matching events may be missing | `truncated_semantic_lists_are_explicit_in_when_coverage` |
