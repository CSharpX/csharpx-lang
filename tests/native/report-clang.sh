#!/bin/sh
# stdout is source data during preprocessing. Chatter is legal for -c and linking.
case " $* " in
    *" -o "*)
        echo "driver message"
        if [ "$CSXX_TEST_FAIL_DRIVER" = 1 ]; then exit 1; fi
        ;;
esac
exec "$REAL_CLANG" "$@"
