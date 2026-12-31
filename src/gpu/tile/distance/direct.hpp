    for (int64_t pair = AscendC::GetBlockIdx(); pair < batches * rows * cols;
         pair += AscendC::GetBlockNum()) {
        int left = int(pair / cols);
        int right = left / rows * cols + int(pair % cols);
        float sum = 0.0f;
        for (int64_t start = 0; start < k; start += tile) {
            int valid = int(k - start < tile ? k - start : tile);
            const AscendC::DataCopyExtParams bytes{1, uint32_t(valid)*4u, 0, 0, 0};
            AscendC::DataCopyPad(u, a[left * k + start], bytes, pad);
            AscendC::DataCopyPad(v, b[right * k + start], bytes, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Sub(t, u, v, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Mul(v, t, t, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::ReduceSum<float>(scalar, v, u, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            sum += scalar.GetValue(0);
            AscendC::PipeBarrier<PIPE_ALL>();
        }
        scalar.SetValue(0, sum);
        AscendC::PipeBarrier<PIPE_ALL>();
        AscendC::Sqrt(t, scalar, 1);
        AscendC::PipeBarrier<PIPE_ALL>();
        AscendC::DataCopyPad(c[pair], t, word);
        AscendC::PipeBarrier<PIPE_ALL>();
    }
