// One resident physical block, with x-major coordinates local to each
// logical block. No physical index is used after computing this record.
struct CsxxCoord { int x, y, z; };
struct CsxxLane { CsxxCoord tid, bid, block, grid; };
CSXX_GRID_INLINE CsxxLane csxx_packed_lane(int index, int gx, int gy, int gz,
                                           int bx, int by, int bz) {
    CsxxLane lane = {{}, {}, {bx, by, bz}, {gx, gy, gz}};
    lane.tid.x = index % bx;
    index /= bx;
    lane.tid.y = index % by;
    index /= by;
    lane.tid.z = index % bz;
    index /= bz;
    lane.bid.x = index % gx;
    index /= gx;
    lane.bid.y = index % gy;
    lane.bid.z = index / gy;
    return lane;
}
CSXX_GRID_INLINE CsxxLane csxx_native_lane() {
    return {{int(threadIdx.x), int(threadIdx.y), int(threadIdx.z)},
            {int(blockIdx.x), int(blockIdx.y), int(blockIdx.z)},
            {int(blockDim.x), int(blockDim.y), int(blockDim.z)},
            {int(gridDim.x), int(gridDim.y), int(gridDim.z)}};
}
#undef CSXX_GRID_INLINE
