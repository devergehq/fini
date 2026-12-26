# Releasing Fini

Fini ships as a signed, notarised `Fini.app` in a zip on GitHub Releases
(REQ-PLT-13, D155). The pipeline is `.github/workflows/release.yml`, adapted from Allele's.

## One-time setup

Five secrets in the `release` environment of `devergehq/fini`, which only `v*` tags and
master can use. To make the environment:

```
gh api -X PUT repos/devergehq/fini/environments/release --input - <<< '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}'
gh api -X POST repos/devergehq/fini/environments/release/deployment-branch-policies -f name='v*' -f type=tag
gh api -X POST repos/devergehq/fini/environments/release/deployment-branch-policies -f name=master -f type=branch
```

A repository secret of the same name works too, until it is deleted. Always pipe through
`/usr/bin/base64`: Homebrew's `base64` rejects `-i`, and `gh secret set` then silently stores
an empty secret.

| Secret | Value |
|---|---|
| `MACOS_CERT_P12` | `/usr/bin/base64 -i DeveloperID.p12 \| gh secret set MACOS_CERT_P12 -R devergehq/fini --env release`. Export **one** "Developer ID Application" identity from Keychain Access (right-click › Export), with its private key. |
| `MACOS_CERT_PASSWORD` | The password chosen at export. |
| `ASC_KEY_P8` | `/usr/bin/base64 -i AuthKey_<id>.p8 \| gh secret set ASC_KEY_P8 -R devergehq/fini --env release` |
| `ASC_KEY_ID` | The `<id>` in the key's file name. |
| `ASC_ISSUER_ID` | App Store Connect › Users and Access › Integrations › Issuer ID. |

### App IDs and profiles (done 2026-12-15; redo when the certificate is renewed)

The team API key can read profiles but not create them (a POST returns 403), so these were
made by hand at developer.apple.com › Certificates, Identifiers & Profiles. The release only
downloads them, finding each by its exact name:

| App ID (macOS, explicit, no capabilities) | Developer ID profile name |
|---|---|
| `au.com.deverge.fini` | `Fini Developer ID` |
| `au.com.deverge.fini.sendhelper` | `Fini Send Helper Developer ID` |

Each profile grants `keychain-access-groups = X5QKPRCC72.*`, which covers the shared group.
A profile names the certificate it was made with, so when the Developer ID certificate is
renewed (it expires 2028-01-12), edit both profiles to include the new certificate.
To check from a Mac, run:
`ASC_KEY_P8=~/.certificates/deverge-team-key.p8 ASC_KEY_ID=5GTC8ZWZVY ASC_ISSUER_ID=<id> python3 scripts/asc-provision.py --check`.

Then run **Actions › release › Run workflow** with mode `check`. It confirms every secret is
set and that the `.p12` holds exactly one Developer ID identity. It also lists the App IDs and
provisioning profiles without creating anything.

## Cutting a release

1. Bump `version` in the root `Cargo.toml` and merge it.
2. `git tag v0.1.0 && git push origin v0.1.0`. The tag must equal the Cargo version.
   `v0.x` and hyphenated tags publish as pre-releases.

The workflow has three jobs, each with only what it needs. A release is built from scratch,
without a build cache, which takes about 11 minutes.

| Job | What it does |
|---|---|
| `tag` | Stops unless the tag is the version in `Cargo.toml`, and names the commit for the other two |
| `build` | Builds with the team ID and `FINI_UPDATE_CHANNEL=stable` compiled in, and assembles the bundle (`scripts/bundle-mac.sh`) |
| `sign` | Checks that it got the app `build` made (`scripts/unwrap-app.sh`). Downloads the two provisioning profiles (`scripts/asc-provision.py`), signs inside-out with the hardened runtime (`scripts/sign-mac.sh`), notarises, staples, and publishes `Fini-vX.Y.Z-macos.zip` and its `.sha256` |

If `sign` fails, "Re-run failed jobs" works for a day; after that, run all jobs again.

## Bundle layout

```
Fini.app/Contents/
  MacOS/Fini                                       the app
  Helpers/fini                                     the CLI (not MacOS/: MacOS/fini and MacOS/Fini
                                                   are one file on a case-insensitive volume)
  Library/LoginItems/FiniSendHelper.app            fini-sendd, with its own embedded profile
  Library/LaunchAgents/au.com.deverge.fini.sendhelper.plist
  embedded.provisionprofile
  Resources/Fini.icns                              placeholder icon (scripts/make-icon.swift)
```

## Installing on a Mac

1. Download the zip from the release, unzip it, and move `Fini.app` to `/Applications`.
2. **Once:** copy the Google client file to Fini's support folder. The repository is public,
   so the file is never built into the app:
   `mkdir -p ~/Library/Application\ Support/Fini && cp <your Fini checkout>/config/google-client.json ~/Library/Application\ Support/Fini/`
   (the file is git-ignored, so only the checkout it was saved in has it).
3. Open Fini and add your accounts.

## Local builds

`scripts/bundle-mac.sh` makes an ad-hoc-signed bundle for trying the layout. A **release**
build made without `FINI_TEAM_ID` refuses the Keychain by design (15 D1), so for day-to-day
local use run a debug build (`cargo run -p fini-app`), which uses the login keychain.

## Checks

- Every PR: `crates/fini-platform/tests/bundle.rs` keeps the plists, the entitlements and the
  bundle script in step with `fini_platform::identity`.
- On a release: the manual steps in `docs/milestones/manual/REQ-PLT-13.md`.
