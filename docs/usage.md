# Usage guide

Every example below is a command you can copy. `Publisher.Package` stands for a real
winget-pkgs package identifier (for example `BurntSushi.ripgrep.MSVC`). Add `--help` to any
command to see all of its options.

PkgScout never opens a pull request unless you say so: `--submit` / `-s` (single commands) or
`--yes` (`apply`, `submit`, `dead-urls --apply`). Without them you only see or save manifests.

## 1. Setup

```sh
pkgscout token update              # store your GitHub token (public_repo scope) in the OS credential store
pkgscout token remove              # forget it again
export GITHUB_TOKEN=ghp_...        # or use an environment variable instead (PowerShell: $env:GITHUB_TOKEN = "...")
pkgscout doctor                    # preflight: git, clone, database, token, fork, rate limits
pkgscout doctor --json             # the same as JSON, for CI
pkgscout config init               # write a starter pkgscout.toml
pkgscout config show               # the settings in use (never prints the token)
```

## 2. Look at what exists

```sh
pkgscout list Publisher.Package                    # all versions
pkgscout list Publisher.Package --count           # how many versions
pkgscout list Publisher.Package --json            # also --pretty-json, --yaml
pkgscout show Publisher.Package                    # the latest manifests
pkgscout show Publisher.Package -v 1.2.3 -i       # only the installer manifest of one version
pkgscout analyze ./installer.exe --hash --json    # what PkgScout detects in an installer file
```

## 3. Update one package

You give the new version and a download URL for **every installer the previous version had**
(one per architecture).

```sh
# One installer
pkgscout update Publisher.Package --version 1.2.3 --urls https://example.com/app-x64.msi

# Several installers (x64, x86, arm64), separated by spaces
pkgscout update Publisher.Package --version 1.2.3 \
  --urls https://example.com/app-x64.msi https://example.com/app-x86.msi https://example.com/app-arm64.msi

# Look first, send nothing: print the manifests
pkgscout update Publisher.Package -v 1.2.3 -u https://example.com/app-x64.msi --dry-run

# Write the manifests to a folder and stop (nothing is submitted)
pkgscout update Publisher.Package -v 1.2.3 -u https://example.com/app-x64.msi -o ./out --exit

# Edit the manifests in $VISUAL / $EDITOR before submitting
pkgscout update Publisher.Package -v 1.2.3 -u https://example.com/app-x64.msi --edit

# Submit the pull request without the prompt, and open it in the browser
pkgscout update Publisher.Package -v 1.2.3 -u https://example.com/app-x64.msi --submit --open-pr

# Say which issue the pull request resolves
pkgscout update Publisher.Package -v 1.2.3 -u https://example.com/app-x64.msi -s --resolves 12345
```

### Fewer URLs than the previous version had

By default `update` stops with an error when you pass fewer URLs than the previous version had
installers, so an architecture is never lost by accident:

```text
1 URL(s) given, but the previous version has 2 installer URLs; pass a --urls value for every installer ...
```

If the vendor really stopped shipping one (for example the x86 build), say so with
`--allow-fewer-urls`:

```sh
# The previous version had x64 and x86; this one only has x64, on purpose
pkgscout update Publisher.Package -v 2.0.0 -u https://example.com/app-x64.msi --allow-fewer-urls
```

Passing the same URL twice counts once.

### Replace an older version (`--replace`)

`--replace` puts **one** pull request together that adds the new version **and deletes the old
one** in the same commit. It does not open a second pull request, and nothing is removed until that
single pull request is merged.

```sh
# Replace the latest existing version
pkgscout update Publisher.Package -v 1.2.4 -u https://example.com/app-x64.msi --replace

# Replace a specific older version
pkgscout update Publisher.Package -v 1.2.4 -u https://example.com/app-x64.msi --replace 1.2.2
```

If the version you name does not exist, the command stops and tells you the closest one.

## 4. Add a brand-new package

```sh
pkgscout new                                                  # asks for everything
pkgscout new Publisher.Package -v 1.0.0 -u https://example.com/app.exe \
  --publisher "Publisher" --package-name "Package" --license MIT \
  --short-description "What it does" --exit -o ./out          # fill in values, save, do not submit
```

## 5. Submit manifests you already have (`submit`)

`submit` sends manifest folders made earlier (by `update -o`, `new -o` or by hand).

```sh
pkgscout submit ./out                       # one package in the folder: asks before submitting
pkgscout submit ./out --yes                 # no question (alias: --submit)
pkgscout submit ./many --all --yes          # every package found in the folder
pkgscout submit ./out --dry-run             # print what would be sent
pkgscout submit ./out --edit                # edit in $EDITOR first
pkgscout submit ./out --yes --open-pr       # and open the pull request in the browser
pkgscout submit ./out --yes --resolves 12345
```

`submit --replace` works like `update --replace`: the old version is deleted in the same pull
request.

```sh
pkgscout submit ./out --yes --replace         # replace the latest existing version
pkgscout submit ./out --yes --replace 1.2.2   # replace this version
```

When a folder holds several packages, `--replace` applies to each of them, so use it with one
package at a time.

## 6. Remove a version

```sh
pkgscout remove Publisher.Package -v 1.2.3 -r "The installer URL is dead"          # shows what it would do
pkgscout remove Publisher.Package -v 1.2.3 -r "The installer URL is dead" --submit # opens the removal pull request
```

## 7. Keep your fork tidy

```sh
pkgscout sync                       # merge upstream changes into your fork
pkgscout cleanup                    # pick merged / closed PR branches to delete
pkgscout cleanup --only-merged
pkgscout cleanup --only-closed
```

## 8. The automated pipeline (many packages)

```sh
pkgscout index                                       # read every package's newest manifest from the winget-pkgs clone
pkgscout sweep --output data/UpstreamNewer.csv       # which packages have a newer upstream version
pkgscout sweep --packages Publisher.Package          # only these packages
pkgscout sweep --repos owner/repo --limit 20         # only these repositories, at most 20
pkgscout plan --csv data/UpstreamNewer.csv --urls    # verify each one and write the update commands (never submits)
```

`apply` turns the plan into manifests. It is a dry run unless you add `--yes`.

```sh
pkgscout apply                              # dry run: generate manifests, send nothing
pkgscout apply --diff                       # dry run with a line-by-line YAML diff against the current manifest
pkgscout apply --review                     # show diffs for items currently held for review
pkgscout apply --review --yes               # submit the review-held items after inspection
pkgscout apply --json                       # same, as JSON (exit 0 clean, 2 needs review, 1 failures)
pkgscout apply --yes                        # open the pull requests
pkgscout apply --yes --limit 5              # at most 5 pull requests
pkgscout apply --only "Microsoft.*,Foo.Bar" # only these packages (`*` matches anything)
pkgscout apply --report run.csv             # also write the results to a CSV
pkgscout apply --status --json              # state of every submitted PR (merged, closed, waiting, failed)
pkgscout apply --log                        # the saved run log
pkgscout apply --only-failed --yes          # run again only the items that failed last time
pkgscout apply --retry-failed --yes         # the same thing under another name
pkgscout apply --fresh --yes                # try everything again, even what was already submitted
```

## 9. Dead installer URLs

```sh
pkgscout dead-urls                         # check URLs and write dead_urls.csv, dead_versions.csv, dead_remove_commands.txt
pkgscout dead-urls --report-only           # only rewrite the reports from earlier checks
pkgscout dead-urls --max-urls 500 --minutes 5
pkgscout dead-urls --apply                 # dry run of the removals
pkgscout dead-urls --apply --yes --limit 3 # open at most 3 removal pull requests
pkgscout dead-urls --apply --only "Foo.*"  # only these packages
pkgscout dead-urls --log                   # what was recorded earlier
```

## 10. Other tools

```sh
pkgscout vanity --help         # installer URLs reused with different hashes
pkgscout coverage --help       # who keeps each package up to date
pkgscout stats                 # counts, timings, and health metrics (`ssrf_blocks`, `incomplete_results`, `rate_limits`) of recent runs
pkgscout health                # database and cache check before a long run
pkgscout probe --help          # why a repository's version could not be read
pkgscout rules-check --help    # test website rules
pkgscout complete zsh > ~/.zfunc/_pkgscout   # shell completion (bash, zsh, fish, powershell)
```

## Common questions

**Does anything get submitted by accident?** No. Pull requests are only opened with `--submit`,
`--yes`, or after you confirm the prompt.

**Does `--replace` open two pull requests?** No, one: it adds the new version and deletes the old
one in the same commit.

**How do I drop an architecture on purpose?** `update ... --allow-fewer-urls`.

**How do I run just the failed items again?** `apply --only-failed --yes` (or `--retry-failed`).
