# REQ-PLT-14: manual evidence

## Why no test

The Acceptance line needs two published, signed, notarised releases, a real download from GitHub and a network capture. Tests make no network calls and have no Developer ID signature, so the network path, the codesign check on a real bundle and the swap of an installed app are checked by hand on each first release of a new updater.

## Steps

1. Install v0.1.1, the first release with the updater (v0.1.0 predates it), in `/Applications` and open it. Publish v0.1.2 with the release workflow.
2. Start Little Snitch or `sudo tcpdump -i any -n 'tcp port 443'`, then choose Fini › Check for Updates…. The toast says "Fini 0.1.2 is ready. It installs when you quit Fini." and the banner says the same. The only hosts contacted are api.github.com, github.com, objects.githubusercontent.com and release-assets.githubusercontent.com.
3. Open a compose window, type a word, and quit. Reopen: the version is unchanged and the banner is back.
4. Close the compose window (saving the draft) and quit. Wait two seconds and reopen: About Fini shows 0.1.2. `~/Library/Caches/au.com.deverge.fini/updates/update.log` ends with `installed /Applications/Fini.app`.
5. Tampering is not reproduced by hand: a download whose sha256, signature or version does not match is discarded before staging, which the tests below show on real files. Fini keeps running the installed version.

### Tests covering the testable part

Logic tests run in `cargo test -p fini-platform` and `cargo test -p fini-app`:
- `plt_14_never_installs_with_unsaved_compose_or_pending_outbox`
- `plt_14_updater_contacts_only_allowed_https_hosts`
- `plt_14_a_github_shaped_release_download_arrives`
- `plt_14_a_redirect_off_the_allowed_hosts_is_refused_and_nothing_is_staged`
- `plt_14_redirects_are_limited`
- `plt_14_the_users_curl_config_is_not_read`
- `plt_14_picks_the_highest_newer_release_whatever_the_order`
- `plt_14_a_newest_release_without_assets_waits_rather_than_falling_back`
- `plt_14_a_matching_download_passes_and_a_tampered_one_fails`
- `plt_14_a_staged_app_whose_version_differs_from_the_tag_is_rejected`
- `plt_14_a_staged_app_failing_the_signature_check_is_rejected`
- `plt_14_the_helper_swaps_in_the_new_version_and_cleans_up`
- `plt_14_a_failed_helper_leaves_the_installed_app_alone`
- `plt_14_local_builds_never_update_themselves`
- `plt_14_a_translocated_or_unwritable_app_does_not_update`
- `plt_14_a_staged_update_shows_the_install_at_quit_banner`
