#!/usr/bin/env bash
# Writes the bot account's profile README with its pull request counts.
# Needs GH_TOKEN of the bot and the public repository <login>/<login>.
set -euo pipefail

login="${1:?usage: bot-profile.sh <login>}"
count() {
  gh api -X GET search/issues -f q="repo:microsoft/winget-pkgs is:pr author:$login $1" --jq .total_count
}
merged=$(count is:merged)
open=$(count is:open)

readme=$(cat <<TEXT
# PkgScout Bot

Automated account that sends WinGet package updates to
[winget-pkgs](https://github.com/microsoft/winget-pkgs) using
[PkgScout](https://github.com/UnarchiveTech/PkgScout).

| Pull requests | Count |
|---|---|
| [Merged](https://github.com/microsoft/winget-pkgs/pulls?q=is%3Apr+author%3A$login+is%3Amerged) | $merged |
| [Open](https://github.com/microsoft/winget-pkgs/pulls?q=is%3Apr+author%3A$login+is%3Aopen) | $open |

Owner: @TejasMate. [Report a problem](https://github.com/UnarchiveTech/PkgScout/issues).
TEXT
)

path="repos/$login/$login/contents/README.md"
new=$(printf '%s\n' "$readme" | base64 | tr -d '\n')
sha=""
if found=$(gh api -X GET "$path" --jq '.sha + " " + (.content | gsub("\n"; ""))' 2>/dev/null); then
  sha=${found%% *}
  if [ "${found#* }" = "$new" ]; then
    echo "bot profile: unchanged"
    exit 0
  fi
fi
gh api -X PUT "$path" -f message="Update pull request counts" -f content="$new" ${sha:+-f sha="$sha"} --silent
echo "bot profile: $merged merged, $open open"
