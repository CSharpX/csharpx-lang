    const int lane = int(threadIdx.x) & 31;
    for (int64_t row = (int64_t(blockIdx.x)*blockDim.x+threadIdx.x)/32; row < m;
         row += int64_t(blockDim.x/32)*gridDim.x) {
        float peak = 0.0f;
        for (int64_t j = lane; j < k; j += 32) {
            float v = x[row*k+j], a = v < 0.0f ? -v : v;
            if (a > peak && a <= 3.402823466e38f) peak = a;
        }
        for (int delta = 16; delta > 0; delta >>= 1) {
            float other = SHUFFLE_PEAK;
            if (other > peak) peak = other;
        }
        float step = peak == 0 ? 1.0f : peak / 127.0f;
        if (step < 1.17549435e-38f) step = 1.17549435e-38f;
        if (!lane) scale[row] = step;
        for (int64_t j = lane; j < k; j += 32) {
            float value = x[row*k+j];
            PACK_ONE
            q[row*k+j] = code;
        }
    }
