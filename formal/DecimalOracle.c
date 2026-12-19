// Exercise the same private entry points as the UTF-8 parser, with no
// terminator after the input. Unaligned ranges end at the allocation edge.
#include "../runtime/csxx.c"

static void observe(const unsigned char *p, int len, int bits, int prefix) {
    int64_t result = -1, scalar = -1;
    int32_t consumed = -1, used = -1;
    int status = parse_decimal((const char *)p, len, bits, &result,
                               prefix ? &consumed : NULL, 0);
    int fallback = parse_decimal((const char *)p, len, bits, &scalar,
                                 prefix ? &used : NULL, 1);
    if (status != fallback || result != scalar || consumed != used)
        FAIL("shared and private parsing differ");
    printf("%d %" PRIu64 " %" PRId32, status, (uint64_t)result, consumed);
}

int main(void) {
    int bits, len, offset;
    while (scanf(" decimal %d %d %d", &bits, &offset, &len) == 3) {
        if (offset < 1 || offset > 8 || len < 0 || len > 256) return 1;
        unsigned char *base = malloc((size_t)(offset + len));
        if (!base) return 2;
        memset(base, '9', (size_t)offset);
        unsigned char *p = base + offset;
        for (int i = 0; i < len; i++) {
            unsigned value;
            if (scanf(" %u", &value) != 1 || value > 255) return 3;
            p[i] = (unsigned char)value;
        }
        if (len >= 8) {
            uint32_t value = 0;
            int count = packed_prefix(p, &value);
            printf("%d %" PRIu32 " ", count, value);
            if (eight_digits(p, &value)) printf("%" PRIu32 " ", value);
            else printf("invalid ");
        }
        observe(p, len, bits, 0);
        putchar(' ');
        observe(p, len, bits, 1);
        putchar('\n');
        free(base);
    }
    return feof(stdin) ? 0 : 4;
}
