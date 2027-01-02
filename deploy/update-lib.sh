# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.
#
# What the update scripts of the sites share. They read it before git changes any file.
#
# A script calls `choose_version "$@"` once and `install` for each site. Before it changes a site, it copies the
# database and prints where to. The images of a version stay under the name of its commit, so that going back to it
# needs no new build.
#
# Settings: KEEP_DIR (~/optn-hedge-backups, for the copies), BUILD_JOBS (6).

fail() {
  echo "$PWD: $1" >&2
  exit 1
}

need_clean_checkout() {
  local changes
  changes=$(git status --short --untracked-files=no)
  case $changes in
    '') ;;
    ' M open') fail 'the folder "open" is not at the version that this one belongs to. Without changes of your own in it, "git submodule update --init" puts that right' ;;
    *) fail 'this checkout has changes of its own' ;;
  esac
}

# Takes the images of this version, or builds them. $@ is the docker compose command of the site.
get_images() {
  local image images missing=
  images=$("$@" config --images)
  for image in $images; do docker tag "$image:$commit" "$image" 2>/dev/null || missing=yes; done
  test -n "$missing" || return 0
  "$@" build -q --build-arg CARGO_BUILD_JOBS="${BUILD_JOBS:-6}"
  for image in $images; do docker tag "$image" "$image:$commit"; done
}

# An update never moves a site to other data: with an empty folder it would look like one that works. $@ after the
# container is the docker compose command of the site.
need_same_data() {
  local server=$1 now config
  shift
  now=$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/data"}}{{or .Name .Source}}{{end}}{{end}}' "$server") ||
    fail "there is no $server here yet. Start the site once by hand, as its README says"
  config=$("$@" config --format json) || fail "the settings of $server are not complete. This site was not changed"
  printf '%s' "$config" | python3 -c '
import json, os, sys

config = json.load(sys.stdin)
mounts = config["services"]["server"]["volumes"]
data = next(mount for mount in mounts if mount["target"] == "/data")
source = data["source"]
if data["type"] == "volume":
    same = config["volumes"][source]["name"] == sys.argv[1]
else:
    same = os.path.realpath(source) == os.path.realpath(sys.argv[1])
sys.exit(not same)
' "$now" || fail "the new settings of $server name another place for its data than $now. This site was not changed"
}

# Runs a command as a user next to the data of a server, with a folder of this computer in addition.
beside() {
  local server=$1 user=$2 folder=$3 command=$4
  docker run --rm --network none --user "$user" --volumes-from "$server" -v "$folder" \
    "$(docker inspect -f '{{.Image}}' "$server")" sh -c "$command"
}

# Stops the server first, so that nothing is missing in the copy.
keep_database() {
  local server=$1 copy="$keep/$1"
  mkdir -p "$copy"
  docker stop "$server" >/dev/null
  beside "$server" "$(id -u):$(id -g)" "$copy:/copy" 'cp /data/optn-hedge.db* /copy/' ||
    go_on_as_before "$server" "its database cannot be copied to $copy"
  ls -l "$copy"
}

# The copy is on the disk of the server before anything there is removed.
put_database_back() {
  local server=$1
  beside "$server" "$(docker inspect -f '{{.Config.User}}' "$server")" "$old/$server:/copy:ro" \
    'cd /data && rm -rf back && mkdir back && cp /copy/optn-hedge.db* back/ && rm -f optn-hedge.db* && mv back/* . && rmdir back' ||
    go_on_as_before "$server" "the database in $old/$server cannot be put back"
}

go_on_as_before() {
  docker start "$1" >/dev/null
  fail "$2. The server runs again as it was"
}

# Puts the version in the current directory on a site.
install() {
  local server=$1 port=$2
  shift 2
  test -z "$old" || test -f "$old/$server/optn-hedge.db" || fail "$old has no copy of the database of $server"
  need_same_data "$server" "$@"
  get_images "$@"
  keep_database "$server"
  test -z "$old" || put_database_back "$server"
  "$@" up -d --no-build --remove-orphans || fail "the site does not start. Its database is in $keep/$server as it was before"
  curl -sf --retry 60 --retry-delay 1 --retry-all-errors "http://127.0.0.1:$port/api/v1/health" && echo && return
  docker logs --tail 5 "$server" >&2
  fail "the site does not answer. Its database is in $keep/$server as it was before"
}

# The website is a repository of its own, and it has this one in the folder `open`, at the version that belongs to it. So
# a site is updated from a checkout of the website, and every version here is one of the website.
switch_to() {
  if [ "$1" = main ]; then git checkout -q main; else git checkout -q --detach "$1"; fi
  git submodule --quiet update --init
}

# Checks out the version named by the first argument, or else the newest `main`, until the script ends. The second
# argument is a copy to take the databases from.
choose_version() {
  old=${2:+$(realpath "$2")}
  PAGE_DIR=${PAGE_DIR:-$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-superproject-working-tree)}
  test -n "$PAGE_DIR" || fail 'this is not the folder "open" of a checkout of the website'
  export PAGE_DIR
  cd "$PAGE_DIR"
  need_clean_checkout
  test "$(git branch --show-current)" = main ||
    fail 'this checkout is not on main. "git checkout main && git submodule update --init" puts that right'
  # From here on git changes files. However this ends, the checkout is at its `main` again, and so is `open`.
  # shellcheck disable=SC2064
  trap "cd '$PWD' && switch_to main" EXIT
  git pull -q --ff-only origin main
  commit=$(git rev-parse --verify -q "${1:-main}^{commit}") || fail "there is no commit $1"
  git log --oneline -1 "$commit"
  # Not BACKUP_DIR: the server has a setting of that name, and docker compose would hand this one on to it.
  keep=${KEEP_DIR:-$HOME/optn-hedge-backups}/$(date +%Y%m%d-%H%M%S)-before-${commit:0:7}

  # Every version comes with the settings of its containers, so they are taken from the same commit.
  switch_to "$commit"
  cd open
}
