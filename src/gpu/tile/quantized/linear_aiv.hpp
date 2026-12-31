    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, TILE_BYTES);
    const int tile = TILE_WIDTH;
    auto u = tmp.Get<float>();
    auto w = u[tile];
    auto product = u[2*tile];
    auto exact = tmp.Get<half>()[6*tile];
    auto packed = tmp.Get<int8_t>()[14*tile];
    auto scalar = u[15*tile/4];
    AscendC::GlobalTensor<float> input, scales, output;
    AscendC::GlobalTensor<int8_t> codes;
    if (k) {
        input.SetGlobalBuffer(x, m*k);
        codes.SetGlobalBuffer(q, n*k);
    }
    scales.SetGlobalBuffer(scale, n);
    output.SetGlobalBuffer(y, m*n);
    const AscendC::DataCopyExtParams word{1,4,0,0,0};
    const AscendC::DataCopyPadExtParams<float> pad{false,0,0,0.0f};
    const AscendC::DataCopyPadExtParams<int8_t> qpad{false,0,0,0};
    const int jobs = ((m-1)/4+1)*n;
    for (int64_t task = AscendC::GetBlockIdx(); task < jobs; task += AscendC::GetBlockNum()) {
        const int first = int(task/n)*4, col = int(task%n);
        const int count = m-first < 4 ? m-first : 4;
        AscendC::DataCopyPad(scalar, scales[col], word, pad);
        AscendC::PipeBarrier<PIPE_ALL>();
        const float s = scalar.GetValue(0);
        AscendC::PipeBarrier<PIPE_ALL>();
        float acc[4] = {0,0,0,0};
        for (int64_t start = 0; start < k; start += tile) {
            int valid = int(k-start < tile ? k-start : tile);
            const AscendC::DataCopyExtParams qbytes{1,uint32_t(valid),0,0,0};
            const AscendC::DataCopyExtParams bytes{1,uint32_t(valid)*4u,0,0,0};
            AscendC::DataCopyPad(packed, codes[col*k+start], qbytes, qpad);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Cast(exact, packed, AscendC::RoundMode::CAST_NONE, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Cast(w, exact, AscendC::RoundMode::CAST_NONE, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Muls(w, w, s, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            for (int r = 0; r < count; ++r) {
                AscendC::DataCopyPad(u, input[(first+r)*k+start], bytes, pad);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::Mul(product, u, w, valid);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::ReduceSum<float>(scalar, product, u, valid);
                AscendC::PipeBarrier<PIPE_ALL>();
                acc[r] += scalar.GetValue(0);
                AscendC::PipeBarrier<PIPE_ALL>();
            }
        }
        for (int r = 0; r < count; ++r) {
            scalar.SetValue(0,acc[r]);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::DataCopyPad(output[(first+r)*n+col], scalar, word);
            AscendC::PipeBarrier<PIPE_ALL>();
        }
    }
