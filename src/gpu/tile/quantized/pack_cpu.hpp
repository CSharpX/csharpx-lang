    for (int row = 0; row < m; ++row) {
        float peak = 0.0f;
        for (int j = 0; j < k; ++j) {
            float a = fabsf(x[row*k+j]);
            if (a > peak && a <= 3.402823466e38f) peak = a;
        }
        float step = peak == 0 ? 1.0f : peak / 127.0f;
        if (step < 1.17549435e-38f) step = 1.17549435e-38f;
        scale[row] = step;
        for (int j = 0; j < k; ++j) {
            float value = x[row*k+j];
            PACK_ONE
            q[row*k+j] = code;
        }
    }
