#!/usr/bin/env bash
# Commit policy gate: every non-merge commit in BASE..HEAD must be authored
# and committed by the project owner, and must not carry AI attribution or
# co-author trailers.
#
# Usage: scripts/check-commits.sh <base-sha> <head-sha>
# Env:   EXPECTED_EMAIL (default: owner's address below)
set -euo pipefail

base=${1:?base sha required}
head=${2:?head sha required}
expected=${EXPECTED_EMAIL:-basarsoyturk03@gmail.com}

# Case-insensitive patterns that must never appear in a commit message.
forbidden='claude|anthropic|co-authored-by:|generated with'

fail=0
count=0
while IFS= read -r sha; do
    count=$((count + 1))
    ae=$(git log -1 --format='%ae' "$sha")
    ce=$(git log -1 --format='%ce' "$sha")
    subject=$(git log -1 --format='%s' "$sha")
    short=${sha:0:9}

    if [[ "$ae" != "$expected" ]]; then
        echo "::error::$short author is <$ae>, expected <$expected>: $subject"
        fail=1
    fi
    if [[ "$ce" != "$expected" ]]; then
        echo "::error::$short committer is <$ce>, expected <$expected>: $subject"
        fail=1
    fi
    if hits=$(git log -1 --format='%B' "$sha" | grep -inE "$forbidden"); then
        while IFS= read -r line; do
            echo "::error::$short message contains forbidden attribution: $line"
        done <<< "$hits"
        fail=1
    fi
done < <(git rev-list --no-merges "$base..$head")

if [[ $fail -ne 0 ]]; then
    echo "Commit policy failed. Fix authorship with 'git rebase -i' / 'git commit --amend --reset-author' and reword messages."
    exit 1
fi
echo "Commit policy ok ($count commit(s) checked)."
