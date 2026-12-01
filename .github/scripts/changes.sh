#!/usr/bin/env bash
# The reader of the CI area map, .github/ci-areas, which says which test suites a change reaches.
#   changes.sh areas < PATHS   the areas a list of paths selects, sorted, or `all`
#   changes.sh test            the map against .github/ci-areas.cases, and the fail-closed rules below
#   changes.sh select          CI: the change's areas from its base, written to $GITHUB_OUTPUT
# The areas are the ones the map's lines name; CI_AREAS_MAP and CI_AREAS_CASES name another map and its cases.
# `select` reads EVENT, BASE_REF, GITHUB_REF, GITHUB_REPOSITORY, GITHUB_WORKFLOW_REF (the workflow it runs in, whose
# runs alone decide the base) and GH_TOKEN (the job's token, `actions: read`). Every failure to read git or the API
# selects `all`. A map it can't read, which names the areas, and a failure to write the outputs exit non-zero, so the
# job fails red, never green.
set -uo pipefail
export LC_ALL=C
dir=$(cd "$(dirname "$0")/.." && pwd)
MAP=${CI_AREAS_MAP:-$dir/ci-areas}
CASES=${CI_AREAS_CASES:-$dir/ci-areas.cases}
[[ $MAP == /* ]] || MAP=$PWD/$MAP # the fixtures below read them from another directory
[[ $CASES == /* ]] || CASES=$PWD/$CASES
AREAS=()                    # the map's areas, sorted (LC_ALL=C): load_map sets them
AREA='^[a-z-]{1,20}$'       # an area's name (`all` is none)
GLOB='^[A-Za-z0-9._/*?-]+$' # what a shell `case` and fnmatchcase read alike

# a selection is exactly `all`, or distinct areas of the map, one space apart, compared as strings; anything else
# (empty, blank, `all rust`, a repeat, a glob, a tab or newline between words) is `all`: a run never skips to green
checked() {
  local a seen=' '
  local -a w
  [ "$1" = all ] && { echo all; return; }
  set -f
  read -ra w <<< "$1"
  set +f
  [ "${#w[@]}" -ge 1 ] && [ "${#w[@]}" -le "${#AREAS[@]}" ] || { echo all; return; }
  for a in "${w[@]}"; do
    [[ " ${AREAS[*]} " == *" $a "* && $seen != *" $a "* ]] || { echo all; return; }
    seen+="$a "
  done
  [ "${w[*]}" = "$1" ] || { echo all; return; } # only the words it checked, as they will be written
  echo "$1"
}

# map_area[i] and map_glob[i] from $MAP, and AREAS; a line is `<area> <glob>`, and `#` starts a comment. Returns 1,
# naming the line, when a line is malformed, and when no line names an area
load_map() {
  local line area glob extra n=0
  local -A seen=()
  map_area=() map_glob=() AREAS=()
  [ -r "$MAP" ] || { echo "cannot read $MAP" >&2; return 1; }
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1))
    line=${line%%#*}
    area='' glob='' extra=''
    read -r area glob extra <<< "$line"
    [ -n "$area" ] || continue
    if [ -z "$glob" ] || [ -n "$extra" ] || ! [[ $area =~ $AREA ]] || ! [[ $glob =~ $GLOB ]]; then
      echo "$MAP:$n: malformed line: $line" >&2
      return 1
    fi
    map_area+=("$area") map_glob+=("$glob")
    [ "$area" = all ] || seen[$area]=1
  done < "$MAP"
  [ "${#seen[@]}" -gt 0 ] || { echo "$MAP names no area" >&2; return 1; }
  mapfile -t AREAS < <(printf '%s\n' "${!seen[@]}" | sort)
}

# the areas that have steps: those whose prefix `[<area>] ` the name of a step under .github/workflows/ carries
step_areas() {
  local a out=()
  for a in "${AREAS[@]}"; do
    if grep -qsE "^[[:space:]]*(- )?name:[[:space:]]*[\"']?\[$a\] " "$dir"/workflows/*.yml; then out+=("$a"); fi
  done
  echo "${out[*]}"
}

# the fixed paths: `all` whatever the map says (every lock file, the toolchain, and a path git quoted)
fixed_all() {
  case "$1" in
    .github/* | rust-toolchain* | Cargo.lock | */Cargo.lock | package-lock.json | */package-lock.json) return 0 ;;
    \"*) return 0 ;;
  esac
  return 1
}

# stdin holds paths, one a line; a path takes every area whose glob matches all of it (`*` matches across `/`), and a
# path no line matches selects `all`. Prints the selected areas, sorted and space-separated, or `all`
select_paths() {
  local p i hit any=0 a
  local -A got=()
  while IFS= read -r p; do
    [ -n "$p" ] || continue
    any=1
    if fixed_all "$p"; then got[all]=1; continue; fi
    hit=0
    for i in "${!map_glob[@]}"; do
      # shellcheck disable=SC2254 # the glob is a pattern on purpose
      case "$p" in ${map_glob[$i]}) got[${map_area[$i]}]=1 hit=1 ;; esac
    done
    [ "$hit" = 1 ] || got[all]=1
  done
  if [ "$any" = 0 ] || [ -n "${got[all]:-}" ]; then echo all; return; fi
  local out=()
  for a in "${AREAS[@]}"; do [ -n "${got[$a]:-}" ] && out+=("$a"); done
  echo "${out[*]}"
}

# every case (`<path> <area>[,<area>...]`: the set the map gives that path alone), then the fail-closed rules a case
# line can't state. The fixtures take their areas and step names from the cases: P, the first case path that selects
# an area with steps, and PA, its areas; NAMED, every area a case names
run_test() {
  local line path want extra got bad=0 n=0 empty a x y steps
  local -a ws
  local -A named=()
  load_map || return 1
  [ -r "$CASES" ] || { echo "cannot read $CASES" >&2; return 1; }
  steps=" $(step_areas) " P='' PA=''
  while IFS= read -r line || [ -n "$line" ]; do
    line=${line%%#*}
    path='' want='' extra=''
    read -r path want extra <<< "$line"
    [ -n "$path" ] || continue
    n=$((n + 1))
    if [ -z "$want" ] || [ -n "$extra" ]; then echo "malformed case: $line"; bad=1; continue; fi
    want=$(tr ',' '\n' <<< "$want" | sort | paste -sd' ' -)
    read -ra ws <<< "$want"
    for a in "${ws[@]}"; do
      named[$a]=1
      if [ -z "$P" ] && [ "$want" != all ] && [[ $steps == *" $a "* ]]; then P=$path PA=$want; fi
    done
    got=$(printf '%s\n' "$path" | select_paths)
    [ "$got" = "$want" ] || { echo "FAIL $path: want '$want', got '$got'"; bad=1; }
  done < "$CASES"
  for a in "${AREAS[@]}"; do [ -n "${named[$a]:-}" ] || { echo "FAIL area $a: no case selects it"; bad=1; }; done
  unset 'named[all]'
  NAMED="${!named[*]}"
  empty=$(printf '' | select_paths)
  [ "$empty" = all ] || { echo "FAIL an empty path list: want 'all', got '$empty'"; bad=1; }
  for a in 'rust x y' 'Rust x' 'all x'; do # a third field, an area's form, no area
    printf '%s\n' "$a" > "${RUNNER_TEMP:-/tmp}/ci-areas.bad.$$"
    if MAP="${RUNNER_TEMP:-/tmp}/ci-areas.bad.$$" load_map 2> /dev/null; then echo "FAIL the map '$a' loads"; bad=1; fi
  done
  rm -f "${RUNNER_TEMP:-/tmp}/ci-areas.bad.$$"
  load_map || return 1
  x=${AREAS[0]} y=${AREAS[${#AREAS[@]} - 1]}
  for a in '' ' ' "all $x" "$x bogus0" "$x $x" "${x%?}*" '*' all "$x"$'\t'"$y" "$x"$'\n'"$y" " $x $y"; do
    [ "$(checked "$a")" = all ] || { echo "FAIL checked '$a'"; bad=1; }
  done
  [ "$(checked "${AREAS[*]}")" = "${AREAS[*]}" ] || { echo "FAIL checked '${AREAS[*]}'"; bad=1; }
  if [ -n "$P" ]; then
    select_fixtures || bad=1
    reuse_fixtures || bad=1
  else
    echo "FAIL no case selects an area that has steps"
    bad=1
  fi
  echo "$n cases: $([ "$bad" = 0 ] && [ "$n" -gt 0 ] && echo pass || echo FAILED)"
  [ "$bad" = 0 ] && [ "$n" -gt 0 ]
}

# the fail-closed paths of `select`, in a fixture repo whose base walk selects PA alone (HEAD adds P to a green
# HEAD^1), against a fake `gh` that answers every call well but the one under test: each case must select every area
# for its own logged reason, so no other path can mask it; the control must select PA
select_fixtures() {
  local d bad=0 all="areas=${AREAS[*]}" A
  d=$(mktemp -d) || return 1
  (cd "$d" && git init -q repo && cd repo && mkdir docs && echo a > docs/a.md && git add -A &&
    git -c user.name=t -c user.email=t@example.invalid commit -qm A && mkdir -p "$(dirname "$P")" && echo x > "$P" &&
    git add -A && git -c user.name=t -c user.email=t@example.invalid commit -qm B) > /dev/null ||
    { rm -rf "$d"; return 1; }
  A=$(git -C "$d/repo" rev-parse HEAD^1)
  gh() { # `gh api URL --jq EXPR`; $FAKE lists <call>-<fault>s, the call being the runs list, the nightly or the manual
    local k body='{"workflow_runs":[]}'
    case "$2" in
      *event=schedule*) k=nightly ;;
      *event=*) k=manual ;;
      *) k=runs body="{\"workflow_runs\":[{\"id\":1,\"event\":\"push\",\"head_sha\":\"$A\",\"conclusion\":\"success\"}]}" ;;
    esac
    case " $FAKE " in
      *" $k-error "*) return 1 ;;
      *" $k-empty "*) body='{}' ;;
      *" $k-red "*) body='{"workflow_runs":[{"id":2,"conclusion":"failure","created_at":"2026-11-22T02:41:00Z"}]}' ;;
      *" $k-pr "*) body=${body/\"push\"/\"pull_request\"} ;; # the green run on HEAD^1 is a PR run
    esac
    jq -r "$4" <<< "$body"
  }
  one() { # $1: the areas line; $2: the reason the log must give; then the run's environment
    local want=$1 why=$2 kv
    shift 2
    (cd "$d/repo" && export GITHUB_OUTPUT="$d/out" GITHUB_REPOSITORY=o/r EVENT=push GITHUB_REF=refs/heads/main FAKE='' \
      GITHUB_WORKFLOW_REF=o/r/.github/workflows/ci.yml@refs/heads/main
      for kv in "$@"; do export "${kv?}"; done
      : > "$GITHUB_OUTPUT" && run_select > "$d/log" 2>&1 && grep -qxF "$want" "$GITHUB_OUTPUT" && grep -qF "$why" "$d/log") ||
      { echo "FAIL select ($*): want '$want' for '$why', got: $(head -1 "$d/log")"; return 1; }
  }
  one "areas=$PA" "base $A" || bad=1 # the control: the base walk itself
  one "$all" "nightly lookup failed" FAKE=nightly-error || bad=1
  one "$all" "nightly lookup failed" FAKE=nightly-empty || bad=1
  one "$all" "newest nightly run failed" FAKE=nightly-red || bad=1
  one "$all" "green-commit lookup failed" FAKE=runs-error || bad=1
  one "$all" "green-commit lookup failed" FAKE=runs-empty || bad=1
  one "$all" "in workflow unknown" GITHUB_WORKFLOW_REF= || bad=1
  one "$all" "git diff against origin/no/such failed" EVENT=pull_request BASE_REF=no/such || bad=1
  one "$all" "nightly lookup failed" "FAKE=nightly-red manual-error" || bad=1 # red, and the manual lookup fails
  one "$all" "nightly lookup failed" "FAKE=nightly-red manual-empty" || bad=1
  one "$all" "in workflow ci.yaml" GITHUB_WORKFLOW_REF=o/r/.github/workflows/ci.yaml@refs/heads/main || bad=1
  one "$all" "no green commit" FAKE=runs-pr || bad=1 # a pull_request run never makes a commit green
  # an empty or garbled selection is all, never every area off
  # (each stub reads its input, so the pipe into it never fails and only the guard can answer)
  (select_paths() { cat > /dev/null; }; one "$all" "isn't a list of areas") || bad=1
  (select_paths() { cat > /dev/null; echo "${AREAS[0]} bogus0"; }; one "$all" "isn't a list of areas") || bad=1
  (select_paths() { cat > /dev/null; printf '%s\t%s\n' "${AREAS[0]}" "${AREAS[0]}"; }
    one "$all" "isn't a list of areas") || bad=1
  # a map it can't read names no area: no output, and a red job
  (cd "$d/repo" && export GITHUB_OUTPUT="$d/out" MAP="$d/no-map" && : > "$GITHUB_OUTPUT" &&
    ! run_select > /dev/null 2>&1 && [ ! -s "$GITHUB_OUTPUT" ]) ||
    { echo "FAIL select without a map: want a failure and no output"; bad=1; }
  unset -f gh
  rm -rf "$d"
  [ "$bad" = 0 ] && echo "select fixtures: pass"
}

# a main push's reuse of a PR run's pass, in a fixture repo: main's M merges branch f's B (adding P) into A as PR #77,
# M's tree B's; the fake `gh` answers as GitHub would for a reusable PR run, and each case breaks one condition
reuse_fixtures() {
  local d bad=0 now T F any
  local -a g=(-c user.name=t -c user.email=t@example.invalid)
  any="^($(IFS='|' && echo "${AREAS[*]}"))=true\$" # any area's output true
  d=$(mktemp -d) || return 1
  (cd "$d" && git init -q -b main repo && cd repo && mkdir docs && echo a > docs/a.md && git add -A &&
    git "${g[@]}" commit -qm A && git checkout -qb f && mkdir -p "$(dirname "$P")" && echo x > "$P" && git add -A &&
    git "${g[@]}" commit -qm B && git checkout -q main && git "${g[@]}" merge -q --no-ff f -m 'Merge pull request #77 from o/f' &&
    git checkout -qb up main^1 && echo b > docs/b.md && git add -A && git "${g[@]}" commit -qm C &&
    git "${g[@]}" merge -q --no-edit f && git checkout -qb nef main^1 && mkdir -p "$(dirname "$P")" && echo x > "$P" && echo c > docs/c.md &&
    git add -A && git "${g[@]}" commit -qm F2 && git checkout -qb ne main^1 && echo c > docs/c.md && git add -A &&
    git "${g[@]}" commit -qm C2 && git "${g[@]}" merge -q --no-ff nef -m 'Merge pull request #77 from o/f' &&
    git checkout -q main) > /dev/null 2>&1 || { rm -rf "$d"; return 1; } # ne: equal trees, HEAD^1 no ancestor
  T=$(git -C "$d/repo" rev-parse 'main^{tree}')
  now=$(date -u +%s)
  at() { date -u -d "@$((now + $1 * 60))" +%Y-%m-%dT%H:%M:%SZ; } # minutes from now
  gh() { # `gh api [--paginate] URL --jq EXPR`, answered for PR run 21; the variables below break one answer each
    [ "$2" = --paginate ] && set -- "$1" "${@:3}"
    local ok='"conclusion":"success"' body='{"workflow_runs":[]}' a k
    a=$(git -C "$d/repo" rev-parse main^1)
    case "$2" in
      *head_sha=*) [ -z "$APIFAIL" ] || return 1
        body="{\"workflow_runs\":[{\"id\":21,$ok,\"created_at\":\"${RC:-$(at -120)}\",\"head_branch\":\"${BR:-f}\"}]}" ;;
      */jobs*) a='' # a step for each of P's areas, which RS can fail; with ALLSTEPS, one for each area a case names
        for k in $PA; do a+=",{\"name\":\"[$k] t\",\"conclusion\":\"${RS:-success}\"}"; done
        [ -z "$ALLSTEPS" ] || for k in $NAMED; do a+=",{\"name\":\"[$k] u\",$ok}"; done
        body="{\"jobs\":[{\"steps\":[{\"name\":\"tested tree ${TT:-$T}\",$ok}$a]}]}" ;;
      */pulls/77) body="{\"base\":{\"ref\":\"${PB:-main}\"},\"head\":{\"ref\":\"f\"}}" ;;
      */timeline*) body="[{\"event\":\"${BCEV:-base_ref_changed}\",\"created_at\":\"${BC:-2020-01-01T00:00:00Z}\"}]" ;;
      *event=schedule*) if [ -n "$NIGHTRED" ]; then body="{\"workflow_runs\":[{\"id\":3,\"conclusion\":\"failure\",\"created_at\":\"$(at -60)\"}]}"
        elif [ -n "$STARTED" ] && [[ $2 != *status=* ]]; then # the newest nightly in any state: here a running one
          body="{\"workflow_runs\":[{\"id\":6,\"status\":\"in_progress\",\"conclusion\":null,\"created_at\":\"$STARTED\"}]}"; fi ;;
      *"per_page=100&event=workflow_dispatch"*) [ -z "$DISPATCHFAIL" ] ||
        body="{\"workflow_runs\":[{\"id\":7,\"conclusion\":\"failure\",\"created_at\":\"$DISPATCHFAIL\"}]}" ;;
      *event=*) ;;
      *) body="{\"workflow_runs\":[{\"id\":1,\"event\":\"push\",\"head_sha\":\"$a\",$ok}]}" ;;
    esac
    jq -r "$4" <<< "$body"
  }
  re() { # $1: true or false, the reuse the case must give; then the case's variables
    local want=$1 kv
    shift
    (cd "$d/repo" && export GITHUB_OUTPUT="$d/out" GITHUB_REPOSITORY=o/r EVENT=push GITHUB_REF=refs/heads/main \
      GITHUB_WORKFLOW_REF=o/r/.github/workflows/ci.yml@refs/heads/main APIFAIL='' RC='' BR='' TT='' RS='' PB='' BC='' \
      NIGHTRED='' STARTED='' DISPATCHFAIL='' ALLSTEPS='' BCEV=''
      for kv in "$@"; do export "${kv?}"; done
      : > "$GITHUB_OUTPUT" && run_select > /dev/null 2>&1 && grep -qx "reuse=$want" "$GITHUB_OUTPUT" &&
        { [ "$want" = false ] || ! grep -qE "$any" "$GITHUB_OUTPUT"; }) ||
      { echo "FAIL reuse ($*): want reuse=$want"; return 1; }
  }
  re true || bad=1                                                     # A: the control
  re false RS=skipped || bad=1                                         # B: the PR run skipped a selected area
  re false TT=0000000000000000000000000000000000000000 || bad=1        # C: it tested another tree
  re false APIFAIL=1 || bad=1                                          # D: the API fails
  F=$(at -120)
  re false "RC=$F" "BC=$F" || bad=1                                    # E: the base changed at the run's creation
  re false "RC=$F" "BC=$F" BCEV=automatic_base_change_succeeded || bad=1 # E': GitHub changed it
  re false PB=topic/x || bad=1                                            # F: the PR's base isn't main
  re false "RC=$(at -1500)" || bad=1                                   # G: the run is 25 hours old
  re false EVENT=workflow_dispatch || bad=1                            # I: a manual run
  re false NIGHTRED=1 ALLSTEPS=1 "RC=$(at -30)" || bad=1               # J: the nightly is red (all), even for
  #                                                                       a run after it that passed every area
  re false "STARTED=$(at -30)" || bad=1                                # K: a nightly began after the run (still running)
  re true "STARTED=$(at -180)" || bad=1                                # K': the newest nightly began before it
  re false "DISPATCHFAIL=$(at -30)" || bad=1                           # M: a manual full run failed after the run
  re false BR=other || bad=1                                           # L: the run isn't from the PR's branch
  git -C "$d/repo" checkout -q ne && { re false "TT=$(git -C "$d/repo" rev-parse 'ne^{tree}')" || bad=1; } # N: equal
  #                                                                       trees, but HEAD^1 isn't an ancestor of HEAD^2
  git -C "$d/repo" checkout -q up && { re false || bad=1; }            # H: a merge-up: HEAD^1 not an ancestor of HEAD^2
  unset -f gh at
  rm -rf "$d"
  [ "$bad" = 0 ] && echo "reuse fixtures: pass"
}

api() { gh api "repos/$GITHUB_REPOSITORY/actions/workflows/$W/runs?branch=main&status=$1&per_page=$2$3" --jq "$RUNS | $4"; }
RUNS='.workflow_runs | if type == "array" then . else error("no workflow_runs") end' # a 200 without runs is an error

# 0 when W's newest completed nightly run failed and no manual run passed after it, 1 when not, 2 on an error
nightly_red() {
  local n ok
  n=$(api completed 1 '&event=schedule' '.[0] // empty | "\(.conclusion) \(.created_at)"') || return 2
  [ -n "$n" ] && [ "${n%% *}" != success ] || return 1
  ok=$(api success 1 '&event=workflow_dispatch' '.[0].created_at // empty') || return 2
  if [ -n "$ok" ] && [[ $ok > ${n#* } ]]; then return 1; fi
  return 0
}

# a main push's base: prints the first green commit among HEAD^1's 50 first parents, or nothing; returns 1 on an error
main_base() {
  local cands green c
  cands=$(git rev-list --first-parent --max-count=50 HEAD^1) || return 1
  green=$(api completed 100 '' '[.[] | select(.conclusion != "cancelled" and (.event | IN("push", "schedule",
    "workflow_dispatch")))] | group_by(.head_sha) | map(max_by(.id) | select(.conclusion == "success") | .head_sha) | .[]') ||
    return 1
  for c in $cands; do
    if grep -qx "$c" <<< "$green"; then echo "$c"; return 0; fi
  done
}

# prints the PR run whose pass of HEAD's own tree a main push of ci reuses and returns 0; returns 1 when any of the
# five conditions fails or any git or API call errors. $1: the selected areas; $2: HEAD's tree. Called only when the
# base walk found a green base with no red nightly and no error. The run must also postdate the newest
# nightly run, whatever its state (a running one included), and the newest manual full run that didn't pass (it can't
# have seen what those test), and have run on the PR's own branch.
reuse_run() {
  local sel=$1 tree=$2 repo="repos/$GITHUB_REPOSITORY" p1 p2 runs id concl created branch steps a n s t floor has
  has=" $(step_areas) "
  [ "$has" != "  " ] || return 1 # no area has steps: nothing to check a run against
  [ -n "$tree" ] && [ "$(git rev-list --parents -n 1 HEAD | wc -w)" = 3 ] || return 1 # 1: a merge of two parents,
  p1=$(git rev-parse HEAD^1) && p2=$(git rev-parse HEAD^2) || return 1
  git merge-base --is-ancestor "$p1" "$p2" && [ "$(git rev-parse 'HEAD^2^{tree}')" = "$tree" ] || return 1 # equal trees
  a=$(git diff --name-only --no-renames "$p1" HEAD) || return 1
  if grep -q '^\.github/' <<< "$a"; then return 1; fi # 3: no .github/ change
  floor=$(gh api "$repo/actions/workflows/$W/runs?branch=main&per_page=1&event=schedule" \
    --jq "$RUNS"' | .[0].created_at // empty') || return 1 # the newest nightly, in any state
  a=$(api completed 100 '&event=workflow_dispatch' '[.[] | select(.conclusion != "success")] | .[0].created_at // empty') ||
    return 1 # the newest manual full run that didn't pass
  if [[ $a > $floor ]]; then floor=$a; fi
  runs=$(gh api --paginate "$repo/actions/workflows/ci.yml/runs?head_sha=$p2&event=pull_request&per_page=100" \
    --jq "$RUNS"' | .[] | "\(.id) \(.conclusion) \(.created_at) \(.head_branch)"') || return 1
  runs=$(sort -rn <<< "$runs")
  while read -r id concl created branch; do # 2: the newest PR run that names this tree
    [ -n "$id" ] || continue
    steps=$(gh api --paginate "$repo/actions/runs/$id/jobs?filter=latest&per_page=100" \
      --jq '.jobs[].steps[] | "\(.conclusion) \(.name)"') || return 1
    grep -q "^[a-z_]* tested tree $tree\$" <<< "$steps" || continue
    # its age by creation: a re-run moves run_started_at, never created_at
    s=$(date -d "$created" +%s 2> /dev/null) && [ "$concl" = success ] && [ $(($(date +%s) - s)) -lt 86400 ] || return 1
    if [ -n "$floor" ] && ! [[ $created > $floor ]]; then return 1; fi
    for a in $sel; do # 4: each selected area that has steps: they ran in it, `Post` ones too, and passed
      [[ $has == *" $a "* ]] || continue
      n=$(grep -cE "^[a-z_]+ (Post )?\[$a\] " <<< "$steps")
      if [ "$n" = 0 ] || grep -E "^[a-z_]+ (Post )?\[$a\] " <<< "$steps" | grep -qv '^success '; then return 1; fi
    done
    n=$(git log -1 --format=%s HEAD | sed -nE 's/^Merge pull request #([0-9]+) from .*/\1/p') # 5: its base was main
    [ -n "$n" ] && [ "$(gh api "$repo/pulls/$n" --jq '"\(.base.ref) \(.head.ref)"')" = "main $branch" ] || return 1
    a=$(gh api --paginate "$repo/issues/$n/timeline?per_page=100" \
      --jq '.[] | select(.event == "base_ref_changed" or .event == "automatic_base_change_succeeded") | .created_at') ||
      return 1 # a user's retarget, or GitHub's own after a base branch went
    while read -r t; do if [ -n "$t" ] && ! [[ $t < $created ]]; then return 1; fi; done <<< "$a"
    echo "$id"
    return 0
  done <<< "$runs"
  return 1
}

# CI's selection, written to $GITHUB_OUTPUT in one write
run_select() {
  local paths='' why='' base='' sel a r out tree reuse=false run=''
  W=${GITHUB_WORKFLOW_REF:-}
  W=${W%@*}
  W=${W##*/}
  if ! load_map; then
    echo "areas: none: the map can't be read, and it names the areas; this job fails"
    return 1
  elif [ "${EVENT:-}" = pull_request ]; then
    base="origin/${BASE_REF:-}"
    paths=$(git diff --name-only --no-renames "$base...HEAD") || why="git diff against $base failed"
  elif [ "${EVENT:-}" = push ] && [ "${GITHUB_REF:-}" = refs/heads/main ] && [ -z "${W##*.yml}" ] && [ -n "$W" ]; then
    nightly_red
    r=$?
    if [ "$r" = 0 ]; then why="the newest nightly run failed"
    elif [ "$r" = 2 ]; then why="the nightly lookup failed"
    elif ! base=$(main_base); then why="the green-commit lookup failed"
    elif [ -z "$base" ]; then why="no green commit among HEAD^1's 50 first parents"
    else paths=$(git diff --name-only --no-renames "$base" HEAD) || why="git diff against $base failed"
    fi
  else why="event ${EVENT:-none} on ${GITHUB_REF:-no ref} in workflow ${W:-unknown} runs every area"
  fi
  if [ -n "$why" ]; then sel=all; else sel=$(printf '%s\n' "$paths" | select_paths) || sel=all; fi
  [ "$(checked "$sel")" = "$sel" ] || { why="the selection '$sel' isn't a list of areas"; sel=all; }
  echo "areas: $sel (${why:-base $base}; $(printf '%s\n' "$paths" | sed '/^$/d' | wc -l) changed paths)"
  [ "$sel" = all ] && sel="${AREAS[*]}"
  tree=$(git rev-parse 'HEAD^{tree}' 2> /dev/null) || tree=''
  if [ -z "$why" ] && [ "${EVENT:-}" = push ] && [ "${GITHUB_REF:-}" = refs/heads/main ] && [ "$W" = ci.yml ] &&
    run=$(reuse_run "$sel" "$tree"); then # only on its own base: never after a red nightly or an error
    reuse=true
    echo "reuse: ci run $run passed on this very tree, $tree; the area steps are skipped"
  fi
  out="areas=$sel"$'\n'
  for a in "${AREAS[@]}"; do
    if [ "$reuse" = false ] && [[ " $sel " == *" $a "* ]]; then out+="$a=true"$'\n'; else out+="$a=false"$'\n'; fi
  done
  out+="reuse=$reuse"$'\n'"reuse_run=$run"$'\n'"tree=$tree"$'\n'
  printf '%s' "$out" >> "${GITHUB_OUTPUT:?}"
}

case "${1:-}" in
  areas) load_map || { echo all; exit 0; }; select_paths ;;
  test) run_test ;;
  select) run_select ;;
  *) echo "usage: $0 areas|test|select" >&2; exit 2 ;;
esac
