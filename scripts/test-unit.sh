#!/bin/sh
# Tries for real, under systemd and with what packaging/hostrixd.service says,
# what hostrixd needs of the kernel: the sandboxes of the builds and of the
# plugins, and their limits in the cgroup it is delegated. Run by the CI, with
# sudo; tries as the user who runs it, in /var/lib/hostrix/unit-test, removed
# at the end.
set -eu
cd "$(dirname "$0")/.."
unit=packaging/hostrixd.service
dir=/var/lib/hostrix/unit-test

programs=$(cargo test --locked --no-run --message-format=json \
  -p hostrix-build-isolation -p hostrix-plugins -p hostrix-container |
  jq -r 'select(.profile.test == true and .executable != null) | .executable')
[ -n "$programs" ] || { echo "no test was built" >&2; exit 1; }
[ ! -e "$dir" ] || { echo "$dir is there already" >&2; exit 1; }

# The lines of the unit that say what the service may do.
set --
while IFS= read -r line; do
  set -- "$@" -p "$line"
done <<LINES
$(grep -E '^(Delegate|LimitCORE|LimitNOFILE|CapabilityBoundingSet|NoNewPrivileges|Protect[A-Za-z]+|ReadWritePaths|PrivateTmp|Restrict[A-Za-z]+|LockPersonality)=' "$unit")
LINES
[ $# -gt 10 ] || { echo "$unit says too little" >&2; exit 1; }

trap 'sudo rm -rf "$dir"' EXIT
sudo install -d -o "$(id -u)" -g "$(id -g)" "$dir"
number=0
for program in $programs; do
  number=$((number + 1))
  # Out of the home folder, that the service does not see.
  install -m 0755 "$program" "$dir/tests-$number"
done

# Those of Docker where it answers.
docker info >/dev/null 2>&1 && docker=a_build_by_buildkit_is_held_in_the_unit || docker=
for test in delegated_limits_hold_for_real $docker \
  a_jailed_build_writes_only_its_folder_and_sees_nothing_of_hostrix \
  in_the_unit_the_limits_hold; do
  found=0
  for program in "$dir"/tests-*; do
    name=$("$program" --list 2>/dev/null | sed -n "s/^\(.*$test\): test\$/\1/p")
    [ -n "$name" ] || continue
    found=1
    status=0
    out=$(sudo systemd-run --wait --pipe --collect --quiet "$@" \
      --uid="$(id -u)" --gid="$(id -g)" --working-directory="$dir" \
      --setenv=PATH=/usr/bin:/bin --setenv=CGROUP_DELEGATED=1 --setenv=BWRAP_REQUIRED=1 \
      "$program" --exact "$name" --nocapture 2>&1) || status=$?
    case "$status $out" in
      "0 "*"test result: ok. 1 passed"*) echo "unit: $name passed" ;;
      *)
        printf '%s\nunit: %s failed (%s)\n' "$out" "$name" "$status" >&2
        exit 1
        ;;
    esac
  done
  [ "$found" = 1 ] || { echo "$test is not found" >&2; exit 1; }
done

# Where AppArmor refuses user namespaces to programs without a profile
# (Ubuntu), the one of hostrixd allows the sandbox: tried with the path of a
# test in the place of that of hostrixd, then taken back.
restricted=kernel.apparmor_restrict_unprivileged_userns
if before=$(sysctl -n "$restricted" 2>/dev/null) && command -v apparmor_parser >/dev/null; then
  test=a_jailed_build_writes_only_its_folder_and_sees_nothing_of_hostrix
  for program in "$dir"/tests-*; do
    name=$("$program" --list 2>/dev/null | sed -n "s/^\(.*$test\): test\$/\1/p")
    [ -z "$name" ] || break
  done
  profile="$dir/profile"
  sed "s|/usr/local/bin/hostrixd|$program|" packaging/hostrixd.apparmor > "$profile"
  sudo apparmor_parser -r "$profile"
  sudo sysctl -q -w "$restricted=1"
  status=0
  out=$(sudo systemd-run --wait --pipe --collect --quiet "$@" \
    --uid="$(id -u)" --gid="$(id -g)" --working-directory="$dir" \
    --setenv=PATH=/usr/bin:/bin --setenv=BWRAP_REQUIRED=1 \
    "$program" --exact "$name" --nocapture 2>&1) || status=$?
  sudo sysctl -q -w "$restricted=$before"
  sudo apparmor_parser -R "$profile"
  case "$status $out" in
    "0 "*"test result: ok. 1 passed"*) echo "unit: the sandbox is allowed by the AppArmor profile" ;;
    *)
      printf '%s\nunit: the AppArmor profile does not allow the sandbox (%s)\n' "$out" "$status" >&2
      exit 1
      ;;
  esac
fi
echo "unit: all checks passed"
