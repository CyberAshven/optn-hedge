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
  test -z "$(git status --short --untracked-files=no)" || fail 'this checkout has changes of its own'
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
  get_images "$@"
  keep_database "$server"
  test -z "$old" || put_database_back "$server"
  "$@" up -d --no-build --remove-orphans || fail "the site does not start. Its database is in $keep/$server as it was before"
  curl -sf --retry 60 --retry-delay 1 --retry-all-errors "http://127.0.0.1:$port/api/v1/health" && echo && return
  docker logs --tail 5 "$server" >&2
  fail "the site does not answer. Its database is in $keep/$server as it was before"
}

# Checks out the version named by the first argument, or else the newest `main`, until the script ends. The second
# argument is a copy to take the databases from.
choose_version() {
  old=${2:+$(realpath "$2")}
  cd "$(dirname "${BASH_SOURCE[0]}")/.."
  need_clean_checkout
  test "$(git branch --show-current)" = main || fail 'this checkout is not on main'
  git pull -q --ff-only origin main
  commit=$(git rev-parse --verify -q "${1:-main}^{commit}") || fail "there is no commit $1"
  git log --oneline -1 "$commit"
  # Not BACKUP_DIR: the server has a setting of that name, and docker compose would hand this one on to it.
  keep=${KEEP_DIR:-$HOME/optn-hedge-backups}/$(date +%Y%m%d-%H%M%S)-before-${commit:0:7}

  # Every version comes with the settings of its containers, so they are taken from the same commit.
  # shellcheck disable=SC2064
  trap "git -C '$PWD' checkout -q main" EXIT
  git checkout -q --detach "$commit"
}
