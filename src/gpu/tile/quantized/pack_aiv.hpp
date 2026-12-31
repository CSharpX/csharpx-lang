    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, TILE_BYTES);
    const int tile = TILE_WIDTH;
    auto u = tmp.Get<float>();
    auto codes = tmp.Get<int8_t>()[4*tile];
    auto scalar = u[5*tile/4];
    AscendC::GlobalTensor<float> input, scales;
    AscendC::GlobalTensor<int8_t> output;
    if (k) {
        input.SetGlobalBuffer(x, m*k);
        output.SetGlobalBuffer(q, m*k);
    }
    scales.SetGlobalBuffer(scale, m);
    const AscendC::DataCopyExtParams word{1,4,0,0,0};
    const AscendC::DataCopyPadExtParams<float> pad{false,0,0,0.0f};
    for (int64_t row = AscendC::GetBlockIdx(); row < m; row += AscendC::GetBlockNum()) {
        float peak = 0.0f;
        for (int64_t start = 0; start < k; start += tile) {
            int valid = int(k - start < tile ? k - start : tile);
            const AscendC::DataCopyExtParams bytes{1,uint32_t(valid)*4u,0,0,0};
            AscendC::DataCopyPad(u, input[row*k+start], bytes, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            for (int j = 0; j < valid; ++j) {
                float v = u.GetValue(j), a = v < 0.0f ? -v : v;
                if (a > peak && a <= 3.402823466e38f) peak = a;
            }
            AscendC::PipeBarrier<PIPE_ALL>();
        }
        float step = peak == 0 ? 1.0f : peak / 127.0f;
        if (step < 1.17549435e-38f) step = 1.17549435e-38f;
        scalar.SetValue(0,step);
        AscendC::PipeBarrier<PIPE_ALL>();
        AscendC::DataCopyPad(scales[row], scalar, word);
        AscendC::PipeBarrier<PIPE_ALL>();
        for (int64_t start = 0; start < k; start += tile) {
            int valid = int(k - start < tile ? k - start : tile);
            if (k > tile) {
                const AscendC::DataCopyExtParams bytes{1,uint32_t(valid)*4u,0,0,0};
                AscendC::DataCopyPad(u, input[row*k+start], bytes, pad);
                AscendC::PipeBarrier<PIPE_ALL>();
            }
            for (int j = 0; j < valid; ++j) {
                float value = u.GetValue(j);
                PACK_ONE
                codes.SetValue(j, code);
            }
            AscendC::PipeBarrier<PIPE_ALL>();
            const AscendC::DataCopyExtParams outBytes{1,uint32_t(valid),0,0,0};
            AscendC::DataCopyPad(output[row*k+start], codes, outBytes);
            AscendC::PipeBarrier<PIPE_ALL>();
        }
    }
