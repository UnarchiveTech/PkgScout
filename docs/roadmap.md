# Roadmap

What comes after 0.1.0. Nothing here has a date: each item ships when the
runs show it is needed, and the gate below decides what 0.2.0 contains.

## Gate: prove 0.1.0 first

No 0.2.0 work is tagged until the scheduled workflow has shown, on real runs:

- The next 2 or 3 scheduled `Update plan` runs open PRs, and the guards (open
  PRs, recent rejections) do not block them wrongly.
- The first PRs from the priority order (most used packages first) are
  merged, or fail for reasons that are understood.
- CI is green on every platform, including macOS.

If the runs show a different bottleneck (slow review, one validation failure
pattern), the themes below are reordered to fit.

## Theme 1: more PRs that get merged

- **Rate-based rejection guard.** Replace "2 closed PRs in 7 days" with a rate
  over the last N PRs that tells closes by moderators from neutral closes,
  and reports the reason in the status issue.
- **More risk flags** on the existing `risk` system: a large version jump,
  pre-release channel names, unsigned installers where earlier versions were
  signed. Each flag has an action (`allow`, `skip`, `verify`) per package.
- **Learn from validation labels.** Keep a per-package note from labels such
  as `Validation-Installation-Error`, beyond the 30-day pause.
- **More packages.** More source rules for packages outside GitHub, and fewer
  items held for review (installer type, architecture and scope changes).

## Theme 2: automation you can trust

- A warning in the status issue when no scheduled run has happened for 6
  hours or more (GitHub skips scheduled runs).
- A bot-token expiry check in `doctor`; the classic token lasts about 30 days.
- An end-to-end test of `plan` and `apply` on recorded data, so changes to
  ordering and guards are caught by CI.
- A weekly `scoop-candidates` workflow, like the Homebrew one.

## Theme 3: release and reach

- Tag 0.1.0 with attested archives, so the `pkgscout-action` repository can
  run end to end.
- List `pkgscout-action` on the GitHub Marketplace.
- Homebrew stays manual: `brew-candidates` and `brew-sign` produce the list of
  signed and notarized projects, and a person reviews and submits each cask,
  with any AI assistance disclosed as Homebrew requires.

## Not planned

Adaptive polling, fuzzy asset matching, and submitting to other package
managers. Confidence scoring and rule self-healing are only considered if the
run data shows a need.
