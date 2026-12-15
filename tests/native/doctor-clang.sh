#!/bin/sh
case "$1" in
    --version) printf 'clang version 19\nTarget: test-target\n' ;;
    -fsyntax-only) [ "$FAIL" = link ] && exit 0; echo "missing headers" >&2; exit 1 ;;
    *) echo "missing linker"; exit 1 ;;
esac
