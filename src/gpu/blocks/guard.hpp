// Checked host arithmetic for BlockRead/BlockWrite. Propagate invalid
// subexpressions even if they would disappear in a later product by zero.
static inline int csxx_span_count(int64_t n) {
    return n < 0 || n > 2147483647 ? -1 : int(n);
}
static inline int csxx_span_add(int a, int b) {
    return a < 0 || b < 0 ? -1 : csxx_span_count(int64_t(a) + b);
}
static inline int csxx_span_mul(int a, int b) {
    return a < 0 || b < 0 ? -1 : csxx_span_count(int64_t(a) * b);
}
static inline int csxx_span_div(int a, int b) {
    return a < 0 || b <= 0 ? -1 : a / b;
}
