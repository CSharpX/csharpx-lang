// Each allocation ends exactly at the end of the requested scan. The
// first load may be unaligned. Repeat the scan through the shared path
// with no intervening writes to test the scalar fallback as well.
#include "../runtime/csxx.c"

int main(void) {
    int lo, hi, offset, len;
    while (scanf(" range %d %d %d %d", &lo, &hi, &offset, &len) == 4) {
        if ((unsigned)lo > 255 || (unsigned)hi > 255 ||
            offset < 1 || offset > 16 || (unsigned)len > 80) return 1;
        unsigned char *base = malloc((size_t)(offset + len));
        if (!base) return 2;
        memset(base, lo, (size_t)offset);
        unsigned char *p = base + offset;
        for (int i = 0; i < len; i++) {
            unsigned value;
            if (scanf(" %u", &value) != 1 || value > 255) return 3;
            p[i] = (unsigned char)value;
        }
        int32_t pos = scan_byte_range(p, len, (unsigned char)lo, (unsigned char)hi, 0);
        if (pos != scan_byte_range(p, len, (unsigned char)lo, (unsigned char)hi, 1))
            FAIL("shared and private range scans differ");
        printf("%" PRId32 "\n", pos);
        free(base);
    }
    return feof(stdin) ? 0 : 4;
}
