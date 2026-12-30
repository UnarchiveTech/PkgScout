#!/usr/bin/env bash
# The submit pass of the Update plan workflow, run after planning and once more
# at the end for slots that freed up meanwhile. Needs BOT_TOKEN as GH_TOKEN and
# GITHUB_TOKEN, BOT_LOGIN, OPEN_CAP, and writes to GITHUB_OUTPUT.
set -euo pipefail
report="${1:?usage: submit.sh <report.csv>}"

if [ -z "$GITHUB_TOKEN" ]; then
  echo "::error::The BOT_TOKEN secret is not set."
  exit 1
fi
# The runner's DNS for api.github.com sometimes fails for a whole run;
# every PR check then fails and nothing can be submitted. Stop at once
# instead of trying each item.
reachable=0
for attempt in 1 2 3; do
  if gh api rate_limit --jq .resources.core.limit > /dev/null 2>&1; then
    reachable=1
    break
  fi
  sleep 20
done
if [ "$reachable" -eq 0 ]; then
  echo "skip=the GitHub API was not reachable from the runner (DNS)" >> "$GITHUB_OUTPUT"
  echo "::warning::The GitHub API is not reachable from the runner: nothing was changed."
  exit 0
fi
per_run=25
# Every open PR of the account counts against its limit. Counted from the
# account itself: search can still list a PR closed a moment ago.
open=$(gh api graphql -F login="$BOT_LOGIN" \
  -f query='query($login:String!){user(login:$login){pullRequests(states:OPEN){totalCount}}}' \
  --jq .data.user.pullRequests.totalCount)
since=$(date -u -d '7 days ago' +%F)
# A PR the bot closed itself (a corrected one replaced it) is not a
# rejection; only PRs closed by someone else count.
rejected=0
for n in $(gh api -X GET search/issues \
  -f q="repo:microsoft/winget-pkgs is:pr author:$BOT_LOGIN pkgscout in:body is:closed is:unmerged closed:>=$since" \
  -f per_page=30 --jq '.items[].number'); do
  closer=$(gh api "repos/microsoft/winget-pkgs/issues/$n" --jq '.closed_by.login // ""')
  [ "$closer" = "$BOT_LOGIN" ] || rejected=$((rejected + 1))
done
if [ "$open" -ge "$OPEN_CAP" ]; then
  echo "skip=the bot already has $open open PRs (limit $OPEN_CAP)" >> "$GITHUB_OUTPUT"
  echo "Not submitting: $open open PRs."
  exit 0
fi
if [ "$rejected" -ge 2 ]; then
  echo "skip=$rejected of the bot's PRs were closed without merge in the last 7 days" >> "$GITHUB_OUTPUT"
  echo "Not submitting: $rejected recent rejections."
  exit 0
fi
# Never past the open cap: a run with little room submits less.
limit=$((OPEN_CAP - open))
[ "$limit" -gt "$per_run" ] && limit=$per_run
rc=0
rm -f "$report"
./target/release/pkgscout apply --plan data/plan.json --yes \
  --limit "$limit" --report "$report" || rc=$?
# Exit codes: 0 = clean, 1 = failures recorded in the CSV, 2 = items held for review.
if [ "$rc" -ne 0 ] && [ "$rc" -ne 1 ] && [ "$rc" -ne 2 ]; then
  exit "$rc"
fi
# A second pass adds its rows (without the header) to the first pass's report,
# so the counts and the status issue cover the whole run.
if [ "$report" != data/submit.csv ] && [ -f "$report" ]; then
  if [ -f data/submit.csv ]; then
    # An item that failed in both passes is listed once.
    tail -n +2 "$report" >> data/submit.csv
    awk '!seen[$0]++' data/submit.csv > data/submit.tmp
    mv data/submit.tmp data/submit.csv
  else
    cp "$report" data/submit.csv
  fi
fi
if [ -f data/submit.csv ]; then
  echo "submitted=$(python3 .github/scripts/csvq.py num data/submit.csv 2 submitted)" >> "$GITHUB_OUTPUT"
  echo "submit_failed=$(python3 .github/scripts/csvq.py num data/submit.csv 2 failed)" >> "$GITHUB_OUTPUT"
fi
