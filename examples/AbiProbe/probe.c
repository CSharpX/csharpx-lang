// Include the generated prototypes before the definitions.
#include <csxx.h>
#include <stddef.h>

struct Packet {
    uint8_t Tag;
    uint32_t Sequence;
    double Elapsed;
    float Gain;
    int32_t Delta;
    uint64_t Bytes;
};

int32_t PacketSize(void) { return (int32_t)sizeof(struct Packet); }
int32_t PacketAlignment(void) { return (int32_t)_Alignof(struct Packet); }
int32_t PacketOffset(int32_t field) {
    static const size_t offsets[] = {
        offsetof(struct Packet, Tag), offsetof(struct Packet, Sequence),
        offsetof(struct Packet, Elapsed), offsetof(struct Packet, Gain),
        offsetof(struct Packet, Delta), offsetof(struct Packet, Bytes)
    };
    if (field < 0 || (size_t)field >= sizeof offsets / sizeof *offsets) return -1;
    return (int32_t)offsets[field];
}

static uint32_t sequence;
void SetSequence(uint32_t value) { sequence = value; }
uint32_t GetSequence(void) { return sequence; }
int64_t SignedValue(int32_t value) { return value == INT32_MIN ? INT64_MIN : 0; }
uint64_t UnsignedValue(uint64_t value) { return value; }
float Half(float value) { return value * 0.5f; }

double Mixed(int32_t a, uint32_t b, int64_t c, uint64_t d, float e, double f,
             int32_t g, uint32_t h, int64_t i, uint64_t j) {
    if (a != -7 || b != 11 || c != -13 || d != 17 || g != 19 || h != 23 ||
        i != -29 || j != 31) return 0;
    return (double)e + f;
}
