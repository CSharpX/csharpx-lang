    for (int64_t row = AscendC::GetBlockIdx(); row < batches * rows;
         row += AscendC::GetBlockNum()) {
        AscendC::DataCopyPad(scalar, a[row], word, pad);
        AscendC::PipeBarrier<PIPE_ALL>();
        const float norm = scalar.GetValue(0);
        AscendC::PipeBarrier<PIPE_ALL>();
        for (int64_t start = 0; start < cols; start += tile) {
            int valid = int(cols - start < tile ? cols - start : tile);
            const AscendC::DataCopyExtParams bytes{1, uint32_t(valid)*4u, 0, 0, 0};
            const int base = int(row * cols + start);
            AscendC::DataCopyPad(u, c[base], bytes, pad);
            AscendC::DataCopyPad(v, b[row / rows * cols + start], bytes, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Muls(t, u, -2.0f, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Adds(u, t, norm, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Add(t, u, v, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Relu(u, t, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            if (mode) {
                AscendC::DataCopyPad(c[base], u, bytes);
            } else {
                AscendC::Sqrt(v, u, valid);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::DataCopyPad(c[base], v, bytes);
            }
            AscendC::PipeBarrier<PIPE_ALL>();
        }
    }
