# Changelog

All notable changes to PkgScout are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- The `Update plan` workflow runs every hour, keeps at most 16 pull requests
  open (`OPEN_CAP`), and skips the whole run when no slot is free and no stuck
  pull request can be closed.
- `apply` tries updates it held before last, and with a small `--limit` still
  tries up to 75 items, so held updates no longer leave free slots unused.
- A failed update no longer uses one of the `--limit` slots, and the workflow
  counts open pull requests from the bot's account, so a pull request closed a
  moment earlier frees its slot in the same run.
- A faster `Update plan` run: `sweep` asks non-GitHub sources while it checks
  GitHub, several websites at once but no more than before on any one; dead
  installer URLs are checked every 6 hours and coverage once a day.
- The workflow submits a second time at the end, into slots that freed up
  while it ran.
- An update of a package added to winget-pkgs less than 3 days ago waits, so it
  is not validated as a new package and left in the slower queue.
- The 3-day wait is no longer skipped for a new package whose folder also holds
  older sub-packages.
- An information link that answers with a server error is changed to the same
  address with or without `www.` when that one loads.
- A manifest with two installers winget cannot tell apart (same type,
  architecture, scope and language) is held for review.
- `park` reads details of open and recently closed pull requests only. It no
  longer hits GitHub 502 errors, and no longer misses pull requests older than
  the newest 200.
- `ReleaseNotesUrl` is kept for a GitHub release without notes when the
  published manifest has one.
- `DisplayVersion` is left out when it only repeats the package version and the
  published manifest has none.
- An update no longer loses an installer's own dependencies when the manifest
  also lists some for all installers.
- A program path inside a zip keeps the backslashes of the previous manifest.
- An update is skipped when any other package already lists the same installer file, not only its beta or parent package.
- An update of a package on the winget-pkgs flagged list is skipped.
- `winget-candidates` and a weekly workflow list popular Homebrew projects that publish a Windows file and have no winget package; flagged, already requested and already downloaded projects are left out.
- Installers keep one `ReleaseDate` where the previous version stated one, even when a release file was uploaded again later.
- A version whose pull request you closed is not submitted again, so a parked request does not come back as a new one.
- Workflows save the built program right after building, so a run after a dependency change no longer loses it.
- `park` closes pull requests that have had a validation error for a day, without a comment, and the status issue lists them for review.
- A setup program that reads as x86 keeps the architecture the current manifest states, when the previous file reads the same way.
- An update on another pre-release channel than the package has used (alpha to beta) is opened as a draft pull request.
- An update whose file is named for an older version than the release is held for review.
- The `Update plan` workflow now syncs the bot's fork of winget-pkgs with
  upstream before submitting, and deletes the fork's branches whose pull
  request was merged (`sync`, `cleanup --only-merged --all`).
- `apply` checks each generated manifest against the published manifest
  schema (version 1.28.0, bundled in `assets/`) and holds it for review when it
  does not match.
- `apply` holds an update for review when the program changes its major
  version and depends on a .NET runtime (`Microsoft.DotNet.*`): the new
  release may need another runtime, which the copied dependency would not name.
- `apply` skips an update whose installer files are the same as the package's
  newest version in winget-pkgs (a release tagged again without a change).
- `plan` compares new installer URLs with every package, not only the ones
  with an update, so a renamed project is found when the new package is already
  up to date. Packages on another version line are not counted.
- NSIS installers compressed with bzip2 can be read. They use NSIS's own form
  of the format, which the standard decoder rejected
  (`bzip2: bz2 header missing`).
- When an antivirus engine flags a pull request (`Binary-Validation-Error` or
  `Validation-Defender-Error`), `plan` no longer pauses the package for a set
  time. It skips the flagged version, plans the next release as usual and
  lists the packages it is waiting on in its log.
- Releases are scanned with VirusTotal. The report links are in the release
  notes, and a release with a flagged file stays a draft.
- Saved plan results are not reused after PkgScout itself changes, so new
  checks reach releases that were already planned.
- Tags such as `v2.56.1.windows.2` are read as version `2.56.1.2`, so a
  Windows rebuild is no longer passed over for the first build.
- `plan` no longer gives a package another program's installer: a fallback
  match must share the file's name, and a file another package lists as its
  own is skipped.
- GitHub's API stays reachable on a runner that resolves it to a private
  address, and the address refused for any other host is now named.
- A failed connection is retried next run instead of being saved as a final
  skip, and a plan run that cannot reach GitHub now fails.
- `apply` stops at the first pull request GitHub refuses to create, instead
  of failing every item after it.
- Dead information links are no longer submitted: a moved GitHub license
  link points at the current file, and other dead links are left out.
- The scheduled run keeps the bot's profile page up to date with its merged
  and open pull request counts.
- Settings the new manifest would lose, such as dependencies or switches, are
  copied from the current one when the installers are otherwise the same,
  instead of holding the update.
- A scheduled run submits up to 25 pull requests, up to 50 open at once
  (before: 10 and 20).
- The scheduled plan run starts at minute 17, away from GitHub's busiest time.
- Reusable composite GitHub Action (`action.yml`) for updating WinGet packages
  on release using prebuilt `pkgscout` binaries.
- Structural detectors in `pkgscout-analysis` for Qt Installer Framework
  trailer cookies, Tauri `.taubndl` PE sections, and InstallShield sub-types,
  wired into `Exe::new`, plus CLR `TargetFramework` AnyCPU architecture and
  ARM32 machine ID helpers.
- Heading-level stripper removing boilerplate `Downloads`/`Checksums`/`SHA-256`
  sections from extracted GitHub release notes.
- Zero-quota `HEAD /releases/latest` redirect fallback in `sweep` when both
  Atom feeds and `git ls-remote` fail, and automatic skipping of stale releases
  older than 2.5 years in `plan`.
- Risk flags in `plan`: a release that ships a certificate file (`.cer`,
  `.pfx`, ...) next to an MSIX package gets its package downloaded and its
  signature read; a self-signed or missing signature is skipped
  (`risk: sideload-cert`), because winget validation rejects it with
  `Validation-Certificate-Root`. Packages signed by a certificate authority
  are planned as before. `[[risk]]` rules (`id`, `flag`,
  `action = "verify" | "allow" | "skip"`) change the action per package.
- Per-host outage detection in `dead-urls`: pauses failure scoring for a host
  when its failure rate spikes to ≥50% (10+ checks) against a healthy (<25%)
  historical baseline, preventing CDN/network blips from polluting `url_health`.
- Escalating validation pause in `plan`: a package that fails twice with the
  same `Validation-*` label (without a merged PR in between) stays paused for
  90 days instead of 30.
- `pkgscout apply --review` filters to items currently held for `review`,
  shows their YAML diff in dry-run mode, and submits them with `--yes`.
- `pkgscout apply --diff` prints a line-by-line YAML diff against the current
  installer manifest during dry runs.
- `pkgscout stats` records and displays `ssrf_blocks`, `incomplete_results`,
  and `rate_limits` counters for `plan` and `sweep` runs.
- Standalone `cargo-fuzz` harness in `crates/analysis/fuzz/` targeting
  `.exe`, `.msi`, `.msix`, `.msixbundle`, and `.zip` installer parsing.
- Configurable `AnalysisLimits` struct in `pkgscout-analysis` for NSIS VM
  stack, registry, and virtual filesystem caps.

### Changed
- Switched database locking in `state.rs` from PID-file polling to OS advisory
  locks (`std::fs::File::try_lock()`).
- Replaced regex-based Atom feed parsing in `fetch.rs` with `quick-xml` for
  proper entry scoping and XML entity decoding.
- Reused a shared redirect-limited HTTP client for GitHub vanity URL
  resolution, and centralized `write_csv_row` and `percent_encode_segment`.
- Updated `update-plan` workflow alert deduplication to include submission
  failures and fixed blank-line counting.
- Packages whose identifier starts with `Microsoft.`, and packages whose
  upstream repository belongs to the `microsoft` or `Azure` GitHub account, are
  no longer planned: Microsoft keeps them current itself.

### Fixed
- The `Update plan` workflow stops its submit and dead-version steps at once when the
  GitHub API cannot be reached from the runner (a DNS failure lasted a whole run
  and every item was tried and skipped one by one), and the status issue says why.
- A package is skipped when another package already offers the same release
  files at this version or a newer one (a renamed project whose old package
  stays in winget-pkgs while a new one carries the updates).
- A package is skipped while someone else has an open PR for it, whatever
  spelling their version has (`26.52.0` against `2026.52.0` opened a duplicate).
- `Binary-Validation-Error` (a virus scan detection) now pauses the package like
  the other validation failures, so it is not submitted again at once.
- A new version is skipped when its installer file is already listed by a
  sibling package, such as the stable and the beta package of one project
  (winget marks those `Possible-Duplicate`).
- `apply --limit` counts only items that were submitted or failed. Items held
  for review no longer use up the slots, which had left only 3 to 6 of the 10
  PRs per run when six items were held every time. Work is still bounded:
  a run stops after 3 times the limit in items tried.
- The newest upstream release is now picked with digits inside a version suffix
  read as numbers, so `v1.0.3b14` beats `v1.0.3b9`. WinGet's own text ordering
  ranks `b9` above `b12`, and `plan` had picked an old beta because of it.
  Comparisons against winget-pkgs still follow WinGet's ordering.
- The duplicate-PR check treats `1.0.3-beta.9` and `1.0.3b9` (and the same
  for `alpha`/`a`) as the same version, so a PR another account opened with
  the other spelling is no longer missed.

### Security
- Rejected 0-byte and BOM-aware HTML-on-200 installer downloads (including
  `application/xhtml+xml`), verified CFB root storage CLSIDs to reject `.msp`
  and `.mst` files masquerading as `.msi`, and dropped redundant
  `ElevationRequirement: elevationRequired` / hoisted shared `InstallerLocale`
  during manifest compaction.
- Replaced blocking `sync_channel` sends in the HTTP Tokio runtime with async
  `tokio::sync::mpsc::channel` to prevent worker deadlocks.
- Validated `git ls-remote` target URLs against internal addresses and added
  `--` before remote URLs and generated `git rm -r --` paths.
- Expanded SSRF protections (`0.0.0.0/8`, additional IPv6 special ranges,
  HTTP/HTTPS scheme checks, HTTPS-to-HTTP downgrade refusal, fail-closed URL
  parsing, and redirect policy preservation).
- Capped NSIS VM memory growth, shared `ExtractBudget` across Advanced
  Installer 7z/MSI extraction, streamed size caps for `.appinstaller`,
  public manifests, PE resources, and live SHA-256 checks, and added recursion
  depth caps in rule/manifest parsers.
- Switched manifest temp writes to unique `NamedTempFile::new_in`, applied
  CSV formula neutralization across exports, validated `MZ`/`PE` signatures,
  stripped control characters from OSC 8 hyperlinks, and shell-quoted printed
  update/remove commands.

### Fixed
- The plan now lists packages in priority order (nobody updates them first,
  then popularity tier, then newest) instead of the alphabetical order of the
  sweep file, so `apply --limit` submits the most used packages first.
- The scheduled workflow no longer stops submitting because of PRs the bot
  closed itself to replace them with corrected ones; only PRs closed by
  someone else count as rejections. It now submits up to 10 PRs per run and
  pauses at 20 open PRs.
- Fixed UTF-8 slicing panic in `extra_sources::percent_decode` and unsafe
  branch-name truncation.
- Rejected `incomplete_results: true` search responses in
  `prcheck::package_prs`.
- Fixed integer overflow/underflow checks in NSIS VM jumps and offsets,
  quadratic expansion in MSI `PropertyTable::format`, missing-column indexing
  in MSI tables, and Unicode absolute path detection in `WriteUninstaller`.
- Fixed `target_repo` silent fallback, bare relative DB paths, read-only
  commands opening the write lock, `dead-urls --report-only` pruning,
  `--replace` validation without a closest match, `TokenManager::validate`
  status checks, `submit` error swallowing, and `token remove` prompting when
  no token is stored.
- Fixed `tagpick::is_unstable` patch-letter matching (`1.2.4a`),
  `releases::gitlab_release_from` timezone handling, `coverage` bot matching,
  and offline timeout tests.

## [0.1.0] - 2026-12-19

First release of the Rust tool, renamed from WinGetManifestGeneratorTool.

### Added
- `brew-sign` (macOS only) checks the macOS installers of a `brew-candidates`
  report the way Gatekeeper does and adds `signing`, `team_id`,
  `checked_file` and `signing_detail` columns; `--passing` and `--summary`
  write the passing rows and a Markdown table. It replaces the Python script
  the `Homebrew candidates` workflow used.
- `scoop-candidates` lists popular GitHub projects (100+ stars) that have a
  winget package and a Windows release (zip, 7z, exe or msi) but no manifest
  in the Scoop Main, Extras, Versions, Nonportable or Games buckets, and
  writes `data/scoop_candidates.csv` with a `portable` column. It reads public
  data only and submits nothing.
- `brew-candidates` lists popular GitHub projects (75+ stars) that have a
  winget package and a macOS installer (`.dmg` or `.pkg`) in
  their latest release but are in Homebrew neither as a cask nor as a
  formula, and writes
  `data/brew_candidates.csv`. An app listed under several winget packages
  (a beta channel, a renamed repository) appears once, pre-release packages
  are marked in a `note` column, and BSD installers are ignored. It reads
  public data only and submits nothing.
- The `Homebrew candidates` workflow (weekly, or on demand) runs
  `brew-candidates` and then checks each macOS installer on a macOS runner
  the way Gatekeeper does (`brew-sign`): signed with a Developer ID and notarized. Its
  report has a `signing` column, and a second file lists only the passing
  projects, since Homebrew disables casks that fail the check. Nothing from
  the downloads is run, and nothing is submitted.
- `plan` pauses a package for a month when its latest PR gets a
  `Validation-*` failure label on winget-pkgs (an untrusted signature, an
  install error, ...), and says why in the plan's skipped list. Open PRs of
  yours are refreshed at the start of each run.
- The scheduled workflow can open dead-version removal PRs (at most 2 per
  run) once the repository variable `AUTO_REMOVE_DEAD` is `true`.
- The status issue keeps comments only while something needs attention; they
  are removed when a run is clean again.
- `apply` holds an update for review when the new installer manifest lacks a
  setting the current one has (an upgrade behavior, a portable command alias,
  switches, ...), instead of submitting it with the setting dropped.
- `my_login` / `PKGSCOUT_MY_LOGIN` accept several logins separated by commas
  (`"you,your-bot"`), so PRs from your own account and from an automation
  account both count as yours.
- `index`, `sweep`, `plan`, `apply` pipeline: finds winget-pkgs packages
  whose upstream has a newer release and turns the safe ones into update
  commands.
- Sources: GitHub, GitLab, Gitea/Forgejo/Codeberg and SourceForge.
- Zero-quota sweep from public release feeds and `git ls-remote`, with
  recency-based rechecks spread over runs.
- Per-package tag picking, including learned tag patterns, suffix tags and
  version-line pinning.
- Candidate checks: version style, release flags and age, one-to-one file
  match, file reachability and size, installer type, open and merged PRs,
  maintainer detection, and a skip list.
- Batched GraphQL release lookups, a single open-PR list per run, and
  parallel checks with shared pacing.
- `apply --status` to follow submitted PRs; `debug-csv` with an HTML page;
  `stats`, `vanity`, `health` and `probe`.
- A 3-hourly GitHub Actions workflow that publishes checked update commands
  and never submits pull requests.
- Release workflow publishing Windows, Linux and macOS binaries.
- `config show`: the settings in effect, where they came from, and whether a token is set.
- `config init`: writes a starter `pkgscout.toml`.
- `doctor`: one preflight before a batch run (git, winget-pkgs clone, database, token and scopes, fork and its sync status, REST and GraphQL rate limits; `--json` for CI).
- `[download]` settings `max_download_mb` and `download_timeout_secs` stop oversized or stalled installer downloads (defaults 4096 MB and 1800 s; 0 turns a limit off).
- Maintainer commands (`version-cmp`, `import-rules`, `tags`, `debug-csv`, `recheck-plan`,
  `removal-script`) are hidden from `--help`; they still work.
- `--version` shows the commit the binary was built from.
- A one-line notice when a newer release exists (interactive terminals only,
  once a day; `PKGSCOUT_NO_UPDATE_CHECK=1` turns it off).
- CI checks formatting; weekly dependency audit and monthly GitHub schema refresh workflows.
- `update --allow-fewer-urls` drops installers on purpose; `submit --replace` deletes an older version in the same pull request; `apply --retry-failed` is another name for `--only-failed`.
- `docs/usage.md`: every command with copyable examples.

### Security
- A DNS resolver drops internal addresses from every lookup, so host names that resolve to loopback, the local network or a metadata service are refused, on the first request and after redirects (both HTTP clients).
- The first request to an internal IP address or `localhost` is refused, not only redirects; multicast, benchmarking, documentation, reserved and `192.0.0.0/24` ranges count as internal. All HTTP clients are built from one hardened builder.
- Files taken from one MSIX bundle share one size budget (`download.max_download_mb`), so many entries cannot together exceed it.
- Each release also carries a ready-to-use Homebrew formula (`pkgscout.rb`) with the real version and SHA-256 values.
- Download URLs are checked for internal addresses before any request, including the HTTP-to-HTTPS probe.
- Release archives carry build provenance attestations (`gh attestation verify`), next to the existing `.sha256` files.
- Redirects to loopback, private, link-local and shared-address IPs (and `localhost`) are refused, so a vendor URL cannot send a runner to a cloud metadata service.
- Files copied out of an archive (zip, MSIX bundle, Squirrel package) are capped at `download.max_download_mb`, so a hostile archive cannot fill the disk.
- The update notice keeps its cache in the user's own cache folder, not in the shared temporary folder.
- `apply` works in randomly named temporary folders created exclusively, not predictable paths.
- Two `unwrap` calls on caller invariants (zip prompt, downloader) return errors instead.

### Fixed
- Updates that download the installers no longer drop settings of the previous
  version that cannot be read from the file: `UpgradeBehavior`, the command alias
  of a portable (`PortableCommandAlias`), commands, protocols, file extensions
  and expected return codes. Values detected in the new file still win.
- NSIS analysis no longer prints an `ERROR` line when an installer script reaches
  its own `Abort` while it is simulated (for example a failed prerequisite
  check); this is expected and is logged at debug level only.
- Crafted installers can no longer overflow the stack or loop forever in the analyzer: NSIS `Call` depth is limited to 64, MSI directory tables with parent cycles give no path instead of recursing or looping, Burn install conditions are limited in depth and length, and the NSIS LZMA dictionary is limited to 512 MiB.
- No more panics on short or odd NSIS string blocks, or on an Advanced Installer MSI without `ProductVersion`.
- `removal-script` single-quotes every value and skips rows with control characters, so a plan row cannot inject shell commands.
- PR-title and tag matching no longer panics on text that starts a match with a multi-byte character.
- The scheduled plan workflow's binary cache is keyed on `crates/`, `build.rs` and `assets/` too, so a change there rebuilds the binary.
- Avoided out-of-bounds panics in NSIS `SectionGet`/`SectionSet` debug logging on malformed entries.
- Stopped `RateLimit::new` from panicking when monotonic system uptime is shorter than the rate-limit delay.
- Replaced `.unwrap()` manifest assumptions in `update_version` with explicit errors.
- Routed engine status and PR creation messages to `stderr` so `apply --json` and `dead-urls --apply --json` keep `stdout` valid JSON.
- Installer analysis no longer reserves memory a file's header asks for: a crafted Advanced Installer, NSIS or PE file could make the tool try to allocate tens of gigabytes and abort. Sizes read from a file now grow with the data that arrives, and files over the archive limit are refused.
- Tags with a dash (such as `v0.2.0-rc.1`) are published as pre-releases.
- `update --no-download` writes installer hashes in upper case, as the download path does.
- A failed extra-source probe is no longer cached as "no answer"; it is tried again next run.
- `sweep --vanity-csv` is ignored when its `.prov.json` names another winget-pkgs commit.
- `health` says to run `index` when the database does not exist.
- Output files are written to a temp file and renamed; feed retries honour `Retry-After`.
- Errors from engine commands print as one readable line instead of a blank `Error:` with the message indented below.
- `update` with fewer `--urls` than the previous version had installer URLs fails with a clear error instead of silently dropping installers.
- On Linux and macOS a timed-out child process now takes its whole process group down with it.
- CI workflow token is limited to `contents: read`, and CI also runs on macOS.
- Truncated or oversized PE version-resource blocks are rejected instead of panicking.
- Reads of Burn, Squirrel and MSIX metadata, NSIS solid-data skips and the PE header skip are bounded by the download limit.
- NSIS strings that expand into each other are cut off at a fixed depth.
- A poisoned lock in the dead-URL checker, fetcher or pacer no longer panics the other threads.
- `dead-urls` writes `dead_remove_commands.txt` atomically.
- `dead-urls --apply` keeps going when it cannot record a removal PR it just opened, instead of aborting the run.
- Taking over a stale database lock moves it aside atomically, so two runs cannot both take over or delete a fresh lock.
- The authenticated client only fetches manifest files from GitHub's own file hosts and ignores oversized ones.
- `plan --urls` uses the OS credential store when the token variable is not set.
- `update` counts distinct `--urls` when checking that none of the previous installers is dropped.
- Redirect loops and refused internal addresses are not retried; the no-redirect client uses the hardened builder; `rules` redirect hops are capped at 10; a bad `--workers` value is an error, not a panic.
- Forgejo/Gitea hosts are matched by name prefix or domain, not by substring; Bitbucket paging stays on its API host; PR links are parsed as URLs.
- Pagination stops when a page repeats its cursor or gives none; `.appinstaller` chains are limited to 8 hops and 1 MiB per file; dead-URL host extraction ignores query, fragment and user info.
- An `apply` run that cannot start the GitHub client records every item as failed instead of silently dropping the rest; `config init` cannot overwrite a file created in between.
- A zip with several installer types now analyzes the file whose type is unique, not the first file; MSIX manifests over the limit are an error; Advanced Installer footer and PE section offsets are checked for overflow.
- The installer-analysis crate no longer depends on `reqwest` or `indicatif`.
- `SECURITY.md` and `CONTRIBUTING.md` describe this project; release upload steps take the tag from `env:`.
- The `latest` GitHub URL probe uses the hardened client with a timeout.
- `submit` and the version listing no longer drop packages when entries arrive unsorted; a truncated GitHub tree is reported.
- A failed vanity load or scan no longer wipes the vanity packages saved earlier.
- `dead-urls` and `vanity` CSV files are written through a temporary file, and cells that start with `=`, `+`, `-` or `@` are defused against spreadsheet formulas.
- `plan` keeps the version a sweep chose (learned tag pattern, sibling majors) instead of judging the raw tag again without them.
- A GraphQL error while looking for an existing pull request is reported, not treated as "no pull request".
- Timestamps are parsed as RFC 3339 with offsets and fractions; retry loops no longer sleep after the last attempt; blank tokens send no `Authorization` header; regexes in loops are compiled once.
- `git` calls have timeouts; every HTTP client has a connect timeout; a closed pipe releases the database lock before exiting.
- `doctor` percent-encodes the names it puts into GitHub API paths.
- The plan workflow reads its CSV files with a CSV parser, and a backtick in the data cannot close its code fence.
- Manifest files for a pull request are written through a temporary file and renamed.
- A server that stalls after sending headers is cut off by the response timeout; blocking waits no longer panic on a current-thread runtime.
- NSIS architecture detection from the main executable seeks to the file's real place: solid installers restart the data stream at its start and skip the header and the file offset in the decompressed bytes, and other installers read the file's own block instead of whatever followed the header.
- A rules folder that cannot be read, or a rule-import file that cannot be read, is reported; failures to cache extra-source results or record a sweep run print a warning.
- NSIS script simulation is bounded: strings built from variables stop at 8192 characters (a doubling loop used to ask for 12 GiB and abort), and the whole script may run at most 8 million entries, so a VLC installer now analyzes in seconds instead of running for minutes.

### Changed
- Installer analysis lives in its own workspace crate, `crates/analysis`, so it builds and caches separately. Run `cargo test --workspace` and `cargo clippy --workspace` to cover both crates.
- License changed from MIT to GPL-3.0-or-later.

### Removed
- The earlier Python tool (`legacy/`); it remains in the git history.

[0.1.0]: https://github.com/UnarchiveTech/PkgScout/releases/tag/v0.1.0
