    const int lane = int(threadIdx.x) & 31;
    const int jobs = ((m-1)/4+1)*n;
    for (int64_t task = (int64_t(blockIdx.x)*blockDim.x+threadIdx.x)/32; task < jobs;
         task += int64_t(blockDim.x/32)*gridDim.x) {
        const int start = int(task/n)*4, col = int(task%n);
        const int count = m - start < 4 ? m - start : 4;
        const float s = scale[col];
        float acc[4] = {0, 0, 0, 0};
        for (int64_t j = lane; j < k; j += 32) {
            float w = float(q[col*k+j])*s;
            for (int r = 0; r < 4; ++r)
                if (r < count) acc[r] += x[(start+r)*k+j]*w;
        }
        for (int r = 0; r < count; ++r) {
            for (int delta = 16; delta > 0; delta >>= 1)
                acc[r] += SHUFFLE_SUM;
            if (!lane) y[(start+r)*n+col] = acc[r];
        }
    }
