#!/usr/bin/env bash
# Roll the product site back: revert the last website-changing commits on a branch, in a new worktree, as one
# commit of the docs team; print the commands that land it. It never pushes (docs/dev/site-quality.md).
#
#   scripts/site_rollback.sh                    # revert the newest commit on origin/main that changed website/
#   scripts/site_rollback.sh --range A..B       # revert every commit in A..B that changed website/
#   scripts/site_rollback.sh --branch main --worktree /path/to/new/worktree
#
# Only the commits of the range that touch website/ are reverted (whole commits: a commit that also changed
# tests or the builder is reverted with them, so the tests keep matching the pages).
set -euo pipefail

branch=main
range=""
worktree=""
while [ $# -gt 0 ]; do
  case "$1" in
    --branch) branch="$2"; shift 2 ;;
    --range) range="$2"; shift 2 ;;
    --worktree) worktree="$2"; shift 2 ;;
    -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
    *) echo "site_rollback: unknown argument $1" >&2; exit 2 ;;
  esac
done

repo="$(git rev-parse --show-toplevel)"
git -C "$repo" fetch --quiet origin "$branch"
tip="$(git -C "$repo" rev-parse "origin/$branch")"
if [ -z "$range" ]; then
  last="$(git -C "$repo" log -1 --format=%H "$tip" -- website/)"
  [ -n "$last" ] || { echo "site_rollback: no commit on origin/$branch changed website/" >&2; exit 1; }
  range="${last}^..${last}"
fi
commits="$(git -C "$repo" rev-list "$range" -- website/)"
[ -n "$commits" ] || { echo "site_rollback: no commit in $range changed website/" >&2; exit 1; }

short="$(git -C "$repo" rev-parse --short "$(echo "$commits" | head -n1)")"
name="site/rollback-$short"
worktree="${worktree:-$(mktemp -d)/site-rollback-$short}"
git -C "$repo" worktree add --quiet -b "$name" "$worktree" "$tip"
cd "$worktree"
git config user.name dgxcoder
git config user.email dgxcoder@dreamference.ai
echo "reverting on $name (from origin/$branch $(git rev-parse --short "$tip")):"
git log --no-walk --format='  %h %s' $commits
# rev-list lists newest first: the order a revert must go in.
for commit in $commits; do
  git revert --no-commit "$commit"
done
python3 website/src/website_builder.py > /dev/null
git add -A website
message="website: roll back $(echo "$commits" | wc -l | tr -d ' ') commit(s) of the site, newest $short"
TZ=UTC python3 scripts/as_team.py commit docs -m "$message"
echo
echo "rolled back in $worktree (branch $name); nothing was pushed. Check it, then land it:"
echo "  cd $worktree && python3 website/src/site_static_check.py && python3 scripts/site_quality.py website"
echo "  git push origin $name    # then fast-forward $branch to it once CI is green (never a merge button)"
