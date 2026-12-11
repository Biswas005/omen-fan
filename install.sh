#!/usr/bin/env bash
# Kept for old instructions: everything now lives in setup.sh.
exec "$(dirname "$(readlink -f "$0")")/setup.sh" install "$@"
