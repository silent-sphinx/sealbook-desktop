#!/usr/bin/env bash
# Prints the version to build, from VERSION if set and otherwise from TAG.
# A leading "v" is dropped. Anything that is not MAJOR.MINOR.PATCH, with an
# optional pre-release suffix, is refused: the value ends up in file names.
set -euo pipefail

version="${VERSION:-${TAG:-}}"
version="${version#v}"

pattern='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+([.-][0-9A-Za-z]+)*)?$'
if [[ ! "$version" =~ $pattern ]]; then
  echo "not a usable version: '$version' (expected for example 1.2.3 or v1.2.3-beta.1)" >&2
  exit 1
fi

echo "$version"
