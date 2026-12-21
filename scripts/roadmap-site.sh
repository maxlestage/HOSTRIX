#!/usr/bin/env sh
# Turns ROADMAP.md into site/feuille_donnees.ry, the data of the roadmap page
# of the site (/roadmap): its versions, their phases, each task with whether it
# is done or set aside (⏸). The CI runs it before testing and publishing the
# site, so a box ticked in ROADMAP.md (from a phone, on github.com) shows on the
# site at the next publication.
#
#   scripts/roadmap-site.sh      # then: rythme fmt site/feuille_donnees.ry
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
out="$root/site/feuille_donnees.ry"
awk '
function esc(s) {
  gsub(/\\/, "\\\\", s); gsub(/"/, "\\\"", s); gsub(/\{/, "\\{", s); gsub(/\}/, "\\}", s)
  return "\"" s "\""
}
function close_phase() { if (in_phase) { print "      ]]"; in_phase = 0 } }
function close_version() { close_phase(); if (in_version) { print "  ]]"; in_version = 0 } }
BEGIN {
  print "# The roadmap of HOSTRIX, made from ROADMAP.md by scripts/roadmap-site.sh:"
  print "# do not edit it by hand, edit ROADMAP.md."
  print ""
  print "versions = ["
}
/^## Version / {
  close_version()
  line = substr($0, 12)
  split_at = index(line, " — ")
  if (split_at == 0) { label = line; title = "" } else { label = substr(line, 1, split_at - 1); title = substr(line, split_at + length(" — ")) }
  print "  [" esc(label) " " esc(title) " ["
  in_version = 1
  next
}
/^## / { close_version(); next }
/^### Phase / && in_version {
  close_phase()
  line = substr($0, 11)
  split_at = index(line, " · ")
  number = substr(line, 1, split_at - 1); title = substr(line, split_at + length(" · "))
  print "    [" esc(number) " " esc(title) " ["
  in_phase = 1
  next
}
/^- \[[ x]\] / && in_phase {
  done = (substr($0, 4, 1) == "x") ? "true" : "false"
  rest = substr($0, 7)
  id = rest; sub(/ .*/, "", id)
  text = substr(rest, length(id) + 2)
  paused = "false"
  if (index(text, "⏸") == 1) { paused = "true"; text = substr(text, length("⏸") + 1); sub(/^ +/, "", text) }
  print "        [" esc(id) " " done " " paused " " esc(text) "]"
  next
}
END { close_version(); print "]" }
' "$root/ROADMAP.md" > "$out"
if command -v rythme >/dev/null 2>&1; then
  rythme fmt "$out" >/dev/null
fi
echo "site/feuille_donnees.ry: $(grep -c '^ *\["[0-9]*\.[0-9]*" ' "$out") tasks"
