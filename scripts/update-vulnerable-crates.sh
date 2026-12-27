#!/usr/bin/env bash
# Moves the crates that cargo audit reports to the newest versions Cargo.toml
# allows, leaving every other crate alone, and prints a Markdown summary.
# Needs ../sealbook checked out at .sealbook-ref, or Cargo.lock would be
# resolved against the wrong manifests.
set -euo pipefail

cd "$(dirname "$0")/.."

# cargo audit fails both when it finds something and when it could not look, so
# the report itself is what tells the two apart.
audit() {
  local report
  report=$(cargo audit --json) || true
  if ! jq -e '.vulnerabilities.list | arrays' >/dev/null <<<"$report"; then
    echo "cargo audit gave no report" >&2
    return 1
  fi
  echo "$report"
}

list() {
  jq -r '.vulnerabilities.list[]
    | "- `\(.package.name)` \(.package.version): [\(.advisory.id)](https://rustsec.org/advisories/\(.advisory.id).html), \(.advisory.title)"' <<<"$1"
}

before=$(audit)
specs=()
while IFS= read -r spec; do
  [[ -z "$spec" ]] || specs+=("$spec")
done <<<"$(jq -r '[.vulnerabilities.list[].package | "\(.name)@\(.version)"] | unique[]' <<<"$before")"
if [[ ${#specs[@]} -eq 0 ]]; then
  echo "No crate has a known vulnerability."
  exit 0
fi

cargo update "${specs[@]}"
after=$(audit)

echo "Vulnerabilities found in \`Cargo.lock\`:"
echo
list "$before"
echo
if [[ "$(jq '.vulnerabilities.list | length' <<<"$after")" -eq 0 ]]; then
  echo "Updating the affected crates fixes all of them."
else
  echo "Still there after updating the affected crates. These need a newer version" \
    "allowed in a \`Cargo.toml\`, here or in sealbook, or have no fix yet:"
  echo
  list "$after"
fi
