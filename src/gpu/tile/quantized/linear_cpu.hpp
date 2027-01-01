    for (int row = 0; row < m; ++row) {
        for (int col = 0; col < n; ++col) {
            float acc = 0.0f;
            for (int j = 0; j < k; ++j) {
                float w = float(q[col*k+j]) * scale[col];
                acc += x[row*k+j] * w;
            }
            y[row*n+col] = acc;
        }
    }
