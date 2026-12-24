// The layer's use of D3D12 Memory Allocator (D3D12MemAlloc.h, D3D12MemAlloc.cpp: AMD's, v3.3.0, as
// released with local allocator changes marked `larp:`;
// LICENSE.txt, NOTICES.txt), as C functions for `larp_gpu::texheap`.
//
// A texture is placed in a piece of a heap of one of the allocator's pools (`Heaps`): by what the heap
// may hold (textures that are targets, and those that are not: as the lowest heap tier wants them),
// the textures placed on 4 KiB apart from the others (below), the others by their size, and with
// `LARP_TEX_TRANSIENT=1` the streamed mip handles' textures apart from the rest (#3830's lifetime
// pools, made over this tree's size classes: `transient_of`).
// The pools have a fixed heap size. That is what keeps the allocator's own budget rule out: in its
// default pools, and in a pool that sizes its heaps itself, an allocation made while the process is
// over the system's budget gets a heap of its own before the heaps there are looked at
// (`CalcAllocationParams`, `AllocateMemory`), so their free space is never taken again and every
// texture is a heap. A pool with a fixed heap size has no such path. Whether a pool may make a heap
// is the caller's word (`grow`).
//
// A small texture is placed on 4 KiB where the host allows it (`on_4k`): at the default alignment
// every texture takes a multiple of 64 KiB, and most streamed textures are smaller than that. The
// allocator asks for it only on its own `CreateResource` path, which would own the texture; here
// the caller's `AllocateMemory` is given the sizes the device answers. These textures have heaps of
// their own: tens of thousands of pieces of a few KiB, taken and given back among pieces of
// megabytes, leave free space in which no large texture fits, and a heap is then made for one with
// hundreds of megabytes free (a drive as a Series S: 12 heaps made so with 600 to 870 MB free).
//
// The piece is the texture's private data, so it goes back to the allocator when the host destroys
// the texture, whoever held it last. (With the packer, `LARP_TEX_COMPACT=1`, a `Holder` of the piece
// is, which also keeps its heap's count of bytes taken; without it nothing is counted. #4113, made
// over this tree's pools: each heap's size is its pool's, `Heaps::block_sizes`.)
//
// No C++ exception may leave a function here: they are called from Rust, where one is undefined
// behaviour. Each `extern "C"` function is `noexcept` (a throw that got past the handling below
// would end the process, defined), and what can throw (an allocation, the counts' map, the lock)
// is caught where it happens, with what was made so far given back.
#include "D3D12MemAlloc.h"
#include <vector>

#include <algorithm>
#include <array>
#include <atomic>
#include <cstdint>
#include <mutex>
#include <new>
#include <shared_mutex>
#include <unordered_map>

// {5C2E8E1B-93F4-4B0C-A6D1-3E7F0B2A9C44}
static const GUID PIECE = { 0x5c2e8e1b, 0x93f4, 0x4b0c, { 0xa6, 0xd1, 0x3e, 0x7f, 0x0b, 0x2a, 0x9c, 0x44 } };

// The pools (`Heaps::pools`), by index. Size-segregated to bound external fragmentation:
// [0] medium non-RT (<= 1 MiB, 64 KiB aligned)       -> block / 2 (32 MiB at the default 64 MiB block)
// [1] RT / DS targets (<= block)                      -> block
// [2] tiny 4 KiB-aligned non-RT (<= 128 KiB)          -> block / 4
// [3] large non-RT (1 MiB < size <= 4 MiB)            -> block / 2
// [4] xlarge non-RT (4 MiB < size <= 16 MiB)          -> block
// Non-RT textures > 16 MiB use committed heaps so freeing returns 100% VRAM immediately.
// [5] [6] [7]: [0] [3] [4] for the streamed mip handles' textures (`transient`, only with
// `LARP_TEX_TRANSIENT=1`; #3830): they come and go with the scene, and kept apart from the textures
// that stay, leaving a scene leaves their heaps empty, and an empty heap goes back. A pool makes
// no heap until a piece is asked of it, so without the switch they stay empty.
enum {
    POOL_MEDIUM = 0,
    POOL_TARGET = 1,
    POOL_SMALL = 2,
    POOL_LARGE = 3,
    POOL_XLARGE = 4,
    POOL_MEDIUM_TRANSIENT = 5,
    POOL_LARGE_TRANSIENT = 6,
    POOL_XLARGE_TRANSIENT = 7,
    POOLS = 8,
};

// The transient twin of a size class's pool; the pool itself for targets and the 4 KiB pool (a
// 4 KiB texture is small in any heap, and targets are not streamed).
static int transient_of(int pool) noexcept {
    switch (pool) {
    case POOL_MEDIUM: return POOL_MEDIUM_TRANSIENT;
    case POOL_LARGE: return POOL_LARGE_TRANSIENT;
    case POOL_XLARGE: return POOL_XLARGE_TRANSIENT;
    default: return pool;
    }
}

// The bytes taken in each heap of the pools, so that the layer can move the textures
// of nearly empty heaps into fuller ones and let those heaps go (`larp_gpu::mips` `compact`): a heap
// goes back only empty, and on long drives 0.5-0.8 GB sat free in part-used heaps. Kept only with
// the packer or the spending of the cache (`Heaps::compact`, `mips::heaps_counted`): else the map stays empty and its lock is never taken.
struct Use {
    UINT64 used;
    int pool;
    // Being emptied (`larp_d3d12ma_leaving`): no move may land in it, or it would not empty.
    bool leaving = false;
};
static std::mutex USE_LOCK;
static std::unordered_map<ID3D12Heap*, Use> USE;

// Tests only (`larp_d3d12ma_test_count_fault`): the next `count` fails as an allocation would.
static std::atomic<bool> FAIL_NEXT_COUNT{false};

// Adds a piece's bytes to its heap's count. False, with nothing counted, where that cannot be
// done (no memory for the map's entry, the lock failing).
static bool count(ID3D12Heap* heap, UINT64 len, int pool) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        if (FAIL_NEXT_COUNT.exchange(false)) throw std::bad_alloc();
        Use& use = USE[heap];
        use.used += len;
        use.pool = pool;
        return true;
    } catch (...) {
        return false;
    }
}

// Takes a piece's bytes off its heap's count (`find` and `erase` of a found entry do not throw;
// only the lock could, and then the count stays high, and stays if the heap goes: a later heap at
// the same address is then counted on top of it, past a heap's size. Such a count is never read as
// room: `has_room`).
static void uncount(ID3D12Heap* heap, UINT64 len) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(heap);
        if (it != USE.end()) {
            it->second.used -= it->second.used < len ? it->second.used : len;
            if (it->second.used == 0) USE.erase(it);
        }
    } catch (...) {
    }
}

// A heap of `block` bytes with `used` counted has room for `len` more. A count past the heap's size
// (a stale one, `uncount`) is no room: never `block - used` unchecked, which would wrap.
static bool has_room(UINT64 block, UINT64 used, UINT64 len) noexcept {
    return used <= block && block - used >= len;
}

// Another heap of `pool` than `self` holds more than `used` and has room for `len` (`has_room`);
// `block` is that pool's heap size. Called with `USE_LOCK` held.
static bool any_fuller(ID3D12Heap* self, int pool, UINT64 used, UINT64 len, UINT64 block) {
    for (const auto& [other, use] : USE) {
        if (other != self && use.pool == pool && !use.leaving && use.used > used && has_room(block, use.used, len)) return true;
    }
    return false;
}

// A move's piece lands somewhere worth moving to: in a heap of `pool` (the pool it was asked of) other
// than `away` (the heap the texture leaves), with `away` of that same pool too, that held more than
// `more_than` bytes before it (`away`'s bytes) and no more than a heap's size, `block` (a count past
// it is a stale one, not a fuller heap). Read before the piece is counted. Only the lock can throw:
// then it is no (the move is skipped, nothing else changes).
static bool lands_fuller(ID3D12Heap* heap, int pool, UINT64 away, UINT64 more_than, UINT64 block) noexcept {
    ID3D12Heap* const left = reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(away));
    if (heap == left) return false;
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto from = USE.find(left);
        if (from == USE.end() || from->second.pool != pool) return false;
        auto it = USE.find(heap);
        if (it == USE.end() || it->second.pool != pool || it->second.leaving) return false;
        return it->second.used > more_than && it->second.used <= block;
    } catch (...) {
        return false;
    }
}

// The move out of a heap that is being emptied for which this thread searches a place now, null for
// none (`place`): the allocator passes over the heaps where it may not land. That heap is mostly
// full, so it is among the first walked, and each of its holes would be offered before any other
// heap's. (To hold the refused pieces until another heap came up ended after 64 of them, and an
// 8 MB heap of 16 KiB textures has more holes; and other threads could not take them meanwhile.)
struct Move {
    int pool;
    UINT64 away, more_than, block;
};
static thread_local const Move* MOVING = nullptr;

const void* larp_d3d12ma_moving() noexcept { return MOVING; }

// Called under the pool's lock; `USE_LOCK` is taken last everywhere.
bool larp_d3d12ma_passes(const void* move, ID3D12Heap* heap) noexcept {
    const Move& m = *static_cast<const Move*>(move);
    return !lands_fuller(heap, m.pool, m.away, m.more_than, m.block);
}

// The pool of a heap with pieces counted, -1 if none are (or the lock threw).
static int pool_of(UINT64 heap) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(heap)));
        return it == USE.end() ? -1 : it->second.pool;
    } catch (...) {
        return -1;
    }
}

// What `larp_d3d12ma_texture` answers for a move whose piece would land in no fuller heap: nothing was
// made, and no other pool is tried.
static const HRESULT NOT_FULLER = E_ABORT;

// What a texture holds as its private data with the packer: its piece, and what the counts above
// need when the piece goes back. (Without the packer the piece itself is set under `PIECE`.)
struct Holder final : IUnknown {
    D3D12MA::Allocation* piece;
    ID3D12Heap* heap;
    UINT64 len;
    // The heap's own size, asked of it. (Its pool's: a pool with a heap size set, as all here, makes no
    // heap of another size, `D3D12MemAlloc.cpp` `SupportsCommittedAllocations`; that of the texture
    // alone where the heap is no pool's.)
    UINT64 size;
    // Counted (`count`): all but one whose count failed. `pool` is -1 for a heap of one texture that
    // is no pool's.
    bool pooled;
    int pool;
    std::atomic<ULONG> refs{1};

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) noexcept override {
        if (!out) return E_POINTER;
        if (iid == __uuidof(IUnknown)) {
            AddRef();
            *out = static_cast<IUnknown*>(this);
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() noexcept override { return ++refs; }
    // Never throws (the runtime calls it as the texture goes).
    ULONG STDMETHODCALLTYPE Release() noexcept override {
        const ULONG left = --refs;
        if (left == 0) {
            if (pooled) uncount(heap, len);
            piece->Release();
            delete this;
        }
        return left;
    }
};

// Each cache belongs to one allocator/device. Key the exact queried descriptor,
// including the alignment override, without depending on structure padding.
using AllocationKey = std::array<UINT64, 6>;
static AllocationKey allocation_key(const D3D12_RESOURCE_DESC& d) noexcept {
    return {d.Alignment, d.Width, d.Height | (UINT64(d.DepthOrArraySize) << 32) | (UINT64(d.MipLevels) << 48),
        UINT64(d.Dimension) | (UINT64(d.Layout) << 32),
        UINT64(d.Format) | (UINT64(d.Flags) << 32),
        d.SampleDesc.Count | (UINT64(d.SampleDesc.Quality) << 32)};
}

struct AllocationInfoCache {
    struct Entry {
        AllocationKey key{};
        D3D12_RESOURCE_ALLOCATION_INFO info{};
        bool valid = false;
    };
    struct Shard {
        std::shared_mutex lock;
        std::array<Entry, 256> entries;
    };
    std::array<Shard, 16> shards;
};

struct Heaps {
    D3D12MA::Allocator* allocator;
    D3D12MA::Pool* pools[POOLS];
    // Each pool's heap size (the order above).
    UINT64 block_sizes[POOLS];
    UINT64 block;
    // With the packer (`LARP_TEX_COMPACT=1`) only: the bytes taken per heap are counted (`USE`, a
    // `Holder` as each texture's private data). Pieces are placed best fit either way
    // (`ALLOCATION_FLAG_STRATEGY_MIN_MEMORY`: this tree's placement since before #4113).
    bool compact;
    bool residency_priority;
    AllocationInfoCache* allocation_cache;
};

static const UINT64 MEDIUM_MOST = 1ULL << 20;   // 1 MiB
static const UINT64 LARGE_MOST  = 4ULL << 20;   // 4 MiB
static const UINT64 XLARGE_MOST = 16ULL << 20;  // 16 MiB

static D3D12_HEAP_FLAGS holds(int target) {
    return target ? D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES : D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

// The allocator and its pools of heaps; the heaps' counts kept with `compact` (the packer's).
// When `residency_priority` is non-zero, the RT/DS pool (`POOL_TARGET`) and oversized RT/DS
// committed heaps receive `D3D12_RESIDENCY_PRIORITY_HIGH`, while non-RT/DS pools stay at
// WDDM's default `NORMAL` so streamed textures yield before active targets under VRAM pressure.
extern "C" HRESULT larp_d3d12ma_create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, int compact,
                                          int residency_priority, int cache_allocation_info, Heaps** heaps) noexcept {
    *heaps = nullptr;
    D3D12MA::ALLOCATOR_DESC desc = {};
    desc.pDevice = device;
    desc.pAdapter = adapter;
    // A heap is not zeroed at its making: a piece holds what the texture before it held anyway.
    desc.Flags = D3D12MA::ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED;
    Heaps made = {};
    made.block = block;
    made.compact = compact != 0;
    made.residency_priority = residency_priority != 0;
    const UINT64 tiny_block = block >= (16ULL << 20) ? (block / 4) : block;
    const UINT64 med_block  = block >= (16ULL << 20) ? (block / 2) : block;
    const UINT64 sizes[POOLS] = { med_block, block, tiny_block, med_block, block, med_block, med_block, block };
    for (int i = 0; i < POOLS; ++i) made.block_sizes[i] = sizes[i];
    HRESULT hr = D3D12MA::CreateAllocator(&desc, &made.allocator);
    for (int i = 0; SUCCEEDED(hr) && i < POOLS; ++i) {
        // No `D3D12MA_RECOMMENDED_POOL_FLAGS` (`POOL_FLAG_MSAA_TEXTURES_ALWAYS_COMMITTED`): with it the
        // pool's heaps take the 64 KiB alignment, and an MSAA target, which `place()` allocates with no
        // resource description (so the allocator never commits it), is then refused by
        // `CreatePlacedResource`. Without it the target pool's heaps keep the 4 MiB MSAA alignment.
        D3D12MA::POOL_DESC pool = {};
        pool.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
        pool.HeapFlags = holds(i == POOL_TARGET) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
        pool.BlockSize = made.block_sizes[i];
        if (made.residency_priority && i == POOL_TARGET) {
            pool.ResidencyPriority = D3D12_RESIDENCY_PRIORITY_HIGH;
        }
        hr = made.allocator->CreatePool(&pool, &made.pools[i]);
    }
    if (FAILED(hr)) {
        for (D3D12MA::Pool* pool : made.pools)
            if (pool) pool->Release();
        if (made.allocator) made.allocator->Release();
        return hr;
    }
    *heaps = new (std::nothrow) Heaps(made);
    if (!*heaps) {
        for (D3D12MA::Pool* pool : made.pools) pool->Release();
        made.allocator->Release();
        return E_OUTOFMEMORY;
    }
    if (cache_allocation_info) try {
        (*heaps)->allocation_cache = new (std::nothrow) AllocationInfoCache;
    } catch (...) {
        // An optional cache must not prevent the allocator from starting.
    }
    // With the packer: room for the counts of a run's heaps up front, so that a count seldom
    // allocates (`count` handles it failing all the same). Without it nothing is ever counted.
    if (made.compact) try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        USE.reserve(1024);
    } catch (...) {
    }
    return S_OK;
}

// DirectX-Headers exposes the COM return buffer explicitly on Windows GNU.
static D3D12_RESOURCE_ALLOCATION_INFO ask_allocation_info(ID3D12Device* device, const D3D12_RESOURCE_DESC* desc) {
#if defined(_MSC_VER) || !defined(_WIN32)
    return device->GetResourceAllocationInfo(0, 1, desc);
#else
    D3D12_RESOURCE_ALLOCATION_INFO info;
    return *device->GetResourceAllocationInfo(&info, 0, 1, desc);
#endif
}

static D3D12_RESOURCE_ALLOCATION_INFO allocation_info(Heaps* heaps, ID3D12Device* device,
    const D3D12_RESOURCE_DESC* desc) noexcept {
    auto* cache = heaps->allocation_cache;
    if (!cache) return ask_allocation_info(device, desc);
    const AllocationKey key = allocation_key(*desc);
    UINT64 hash = 14695981039346656037ULL;
    for (UINT64 word : key) hash = (hash ^ word) * 1099511628211ULL;
    hash ^= hash >> 32;
    hash ^= hash >> 16;
    auto& shard = cache->shards[hash & 15];
    auto& slot = shard.entries[(hash >> 4) & 255];
    try {
        std::shared_lock<std::shared_mutex> read(shard.lock);
        if (slot.valid && slot.key == key) return slot.info;
    } catch (...) {
        return ask_allocation_info(device, desc);
    }
    const auto info = ask_allocation_info(device, desc);
    if (info.SizeInBytes != UINT64_MAX && info.SizeInBytes != 0) try {
        std::unique_lock<std::shared_mutex> write(shard.lock);
        slot = {key, info, true};
    } catch (...) {
        // The driver answer remains usable even if the cache cannot be updated.
    }
    return info;
}

// What `desc` takes placed on 4 KiB, where that is allowed and is less than `whole` (what it takes
// at the default alignment): `desc` then names that alignment, as the placed texture's description
// must. Not for a target (the host allows those only the default) nor a texture of several samples.
// A host that cannot place on 4 KiB answers with the default alignment, with a size made larger so
// that it can align the texture itself (vkd3d-proton, where the driver wants more), or with no
// size: each leaves `desc` as it was.
static bool on_4k(Heaps* heaps, ID3D12Device* device, D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_ALLOCATION_INFO* whole) {
    if (desc->Alignment != 0 || desc->SampleDesc.Count != 1 ||
        desc->Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN || desc->Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
        (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)))
        return false;
    desc->Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
    const D3D12_RESOURCE_ALLOCATION_INFO on = allocation_info(heaps, device, desc);
    if (on.SizeInBytes != UINT64_MAX && on.Alignment == D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT &&
        on.SizeInBytes < whole->SizeInBytes) {
        *whole = on;
        return true;
    }
    desc->Alignment = 0;
    return false;
}

// The size class's pool of a texture that fits one (not over `committed_over` in `place`).
static int size_pool(bool target, bool on_small, UINT64 size) noexcept {
    if (target) return POOL_TARGET;
    if (on_small) return POOL_SMALL;
    if (size <= MEDIUM_MOST) return POOL_MEDIUM;
    if (size <= LARGE_MOST) return POOL_LARGE;
    return POOL_XLARGE;
}

static HRESULT take(Heaps* heaps, int pool, const D3D12_RESOURCE_ALLOCATION_INFO* info, bool may_make,
                    D3D12MA::Allocation** piece) noexcept {
    D3D12MA::ALLOCATION_DESC in = {};
    in.CustomPool = heaps->pools[pool];
    in.Flags = (D3D12MA::ALLOCATION_FLAGS)(D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY |
                                           (may_make ? D3D12MA::ALLOCATION_FLAG_NONE : D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE));
    return heaps->allocator->AllocateMemory(&in, info, piece);
}

// A texture of `desc` made in `piece`: in the legacy `state`, or, with `layout` 0 or more, through
// ID3D12Device10 in that barrier layout, as the title's own textures are made
// (`larp_d3d12ma_title_texture`; vodka #4800).
static HRESULT create_placed(ID3D12Device* device, D3D12MA::Allocation* piece, const D3D12_RESOURCE_DESC* desc,
                             D3D12_RESOURCE_STATES state, INT32 layout, ID3D12Resource** texture) noexcept {
    if (layout < 0)
        return device->CreatePlacedResource(piece->GetHeap(), piece->GetOffset(), desc, state, nullptr,
                                            IID_PPV_ARGS(texture));
    ID3D12Device10* device10 = nullptr;
    HRESULT hr = device->QueryInterface(IID_PPV_ARGS(&device10));
    if (FAILED(hr)) return hr;
    D3D12_RESOURCE_DESC1 desc1 = {};
    desc1.Dimension = desc->Dimension;
    desc1.Alignment = desc->Alignment;
    desc1.Width = desc->Width;
    desc1.Height = desc->Height;
    desc1.DepthOrArraySize = desc->DepthOrArraySize;
    desc1.MipLevels = desc->MipLevels;
    desc1.Format = desc->Format;
    desc1.SampleDesc = desc->SampleDesc;
    desc1.Layout = desc->Layout;
    desc1.Flags = desc->Flags;
    hr = device10->CreatePlacedResource2(piece->GetHeap(), piece->GetOffset(), &desc1,
                                         static_cast<D3D12_BARRIER_LAYOUT>(layout), nullptr, 0, nullptr,
                                         IID_PPV_ARGS(texture));
    device10->Release();
    return hr;
}

// A texture of `desc` in `state`, placed in a piece of `info`'s size and alignment (what the device
// answered for `desc`) of a heap, of the pool of the textures on 4 KiB with `on_small`; in a transient
// pool with `transient` (`transient_of`); `grow`, `away`, `more_than` and `how` as
// `larp_d3d12ma_texture`'s, `how` without the 4.
static HRESULT place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, bool on_small, bool transient,
                     D3D12_RESOURCE_STATES state, int grow, UINT64 away, UINT64 more_than, ID3D12Resource** texture,
                     UINT32* how, INT32 layout = -1) noexcept {
    *texture = nullptr;
    *how = 0;
    // A move out of a heap that is to be emptied (`larp_d3d12ma_texture`'s `grow` 3).
    const bool emptying = grow == 3;
    if (emptying) grow = 2;
    const int target = (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
    D3D12MA::Allocation* piece = nullptr;
    HRESULT hr;
    // The pool the piece is cut from; -1 for a heap of its own.
    int pool = -1;
    const UINT64 committed_over = target ? heaps->block : (heaps->block < XLARGE_MOST ? heaps->block : XLARGE_MOST);
    if (grow == 2) {
        // A move (`larp_d3d12ma_where`, the packer): only into the pool of the heap it leaves, only
        // in the heaps there are, and only in a fuller one (below). The texture is the one it moves,
        // so it fits that pool's alignment and heaps as it did.
        pool = pool_of(away);
        if (pool < 0 || (pool == POOL_SMALL) != on_small || (pool == POOL_TARGET) != (target != 0) ||
            info->SizeInBytes > heaps->block_sizes[pool])
            return NOT_FULLER;
        const Move move = {pool, away, more_than, heaps->block_sizes[pool]};
        if (emptying) MOVING = &move;
        hr = take(heaps, pool, info, false, &piece);
        MOVING = nullptr;
    } else if (info->SizeInBytes > committed_over) {
        // A heap of its own makes a heap, so without `grow` the texture first takes room in the
        // heaps there are: a non-target up to a block fits the xlarge pools' heaps (targets over a
        // block, and anything larger, fit none). Only where none has room is its own heap made all
        // the same, counted as both (`how` 3).
        hr = E_OUTOFMEMORY;
        if (!grow && info->SizeInBytes <= heaps->block && !target) {
            if (transient) {
                hr = take(heaps, POOL_XLARGE_TRANSIENT, info, false, &piece);
                if (SUCCEEDED(hr)) pool = POOL_XLARGE_TRANSIENT;
            }
            if (FAILED(hr)) {
                hr = take(heaps, POOL_XLARGE, info, false, &piece);
                if (SUCCEEDED(hr)) pool = POOL_XLARGE;
            }
        }
        if (FAILED(hr)) {
            D3D12MA::ALLOCATION_DESC own = {};
            own.HeapType = D3D12_HEAP_TYPE_DEFAULT;
            own.ExtraHeapFlags = holds(target);
            own.Flags = D3D12MA::ALLOCATION_FLAG_COMMITTED;
            hr = heaps->allocator->AllocateMemory(&own, info, &piece);
            if (SUCCEEDED(hr) && target && heaps->residency_priority) {
#ifdef __ID3D12Device1_INTERFACE_DEFINED__
                ID3D12Device1* device1 = nullptr;
                if (SUCCEEDED(device->QueryInterface(IID_PPV_ARGS(&device1)))) {
                    ID3D12Pageable* pageable = piece->GetHeap();
                    const D3D12_RESIDENCY_PRIORITY priority = D3D12_RESIDENCY_PRIORITY_HIGH;
                    device1->SetResidencyPriority(1, &pageable, &priority);
                    device1->Release();
                }
#endif
            }
            *how = grow ? 2 : 3;
        }
    } else {
        const int base = size_pool(target != 0, on_small, info->SizeInBytes);
        pool = transient ? transient_of(base) : base;
        hr = take(heaps, pool, info, grow != 0, &piece);
        if (FAILED(hr) && !grow) {
            // Past the budget's target a transient texture takes free space of its size class's
            // other pool before a heap is made for it: the transient pools never cost a heap the
            // pools without them would not have made.
            if (pool != base) {
                hr = take(heaps, base, info, false, &piece);
                if (SUCCEEDED(hr)) pool = base;
            }
            if (FAILED(hr)) {
                hr = take(heaps, pool, info, true, &piece);
                *how = 1;
            }
        }
    }
    if (FAILED(hr)) return hr;
    // A move that would land in the heap it leaves, or in one no fuller: the piece goes back
    // before a texture is made in it. The allocator walks its heaps in an order only sorted a
    // step at a time, so the emptier heap a texture leaves is often the first with room.
    if (grow == 2 && !lands_fuller(piece->GetHeap(), pool, away, more_than, heaps->block_sizes[pool])) {
        piece->Release();
        return NOT_FULLER;
    }
    hr = create_placed(device, piece, desc, state, layout, texture);
    if (FAILED(hr)) {
        piece->Release();
        return hr;
    }
    if (!heaps->compact) {
        // Without the packer nothing reads the heaps' counts: the piece is the texture's private
        // data (no holder, no count, no lock here or when the texture goes).
        hr = (*texture)->SetPrivateDataInterface(PIECE, piece);
        // The texture holds the piece now; where it does not, this gives the piece back.
        piece->Release();
        if (FAILED(hr)) {
            (*texture)->Release();
            *texture = nullptr;
        }
        return hr;
    }
    Holder* holder = new (std::nothrow) Holder();
    if (!holder) {
        (*texture)->Release();
        *texture = nullptr;
        piece->Release();
        return E_OUTOFMEMORY;
    }
    holder->piece = piece;
    holder->heap = piece->GetHeap();
    holder->len = piece->GetSize();
    holder->size = holder->heap->GetDesc().SizeInBytes;
    holder->pooled = true;
    holder->pool = pool;
    if (!count(holder->heap, holder->len, holder->pool)) {
        // Nothing was counted, so nothing is to be taken off: the texture, then its piece, go.
        holder->pooled = false;
        (*texture)->Release();
        *texture = nullptr;
        holder->Release();
        return E_OUTOFMEMORY;
    }
    hr = (*texture)->SetPrivateDataInterface(PIECE, holder);
    // The texture holds the piece now; where it does not, this gives the piece back.
    holder->Release();
    if (FAILED(hr) && *texture) {
        (*texture)->Release();
        *texture = nullptr;
    }
    return hr;
}

// A texture of `asked` in `state`, placed in a piece of a heap; `bytes` is the piece's size. With
// `grow` 1 its pool may make a heap for it; with 0, it is placed in the heaps there are, and only
// where none has room is a heap made all the same (`how` 1: the texture is needed). A texture
// larger than its pools' heaps gets a heap of its own (`how` 2); without `grow` it takes room in
// the heaps there are where one can hold it, and a heap of its own made all the same is `how` 3.
// `grow` 2 is a move of the packer's: in the heaps there are or not at all, only into the pool of
// the heap `away` (which holds `more_than` bytes) and only into a fuller heap of it; else
// `NOT_FULLER`, with nothing made. 3: such a move out of a heap that is to be emptied: the search passes
// over the heaps that would not do (`Move`). `transient`: a streamed mip handle's texture, for the transient
// pools (`transient_of`; the caller passes it only with `LARP_TEX_TRANSIENT=1`). `how` has 4 added
// for a texture placed on 4 KiB, and `saved` is what that took less than the default alignment
// would have. A texture the device said it places on 4 KiB and then does not is placed at the
// default alignment.
extern "C" HRESULT larp_d3d12ma_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                           D3D12_RESOURCE_STATES state, int grow, BOOL smallCandidate, int transient,
                                           UINT64 away, UINT64 more_than, ID3D12Resource** texture,
                                           UINT64* bytes, UINT32* how, UINT64* saved) noexcept {
    *texture = nullptr;
    *how = 0;
    *saved = 0;
    D3D12_RESOURCE_DESC desc = *asked;
    const D3D12_RESOURCE_ALLOCATION_INFO whole = allocation_info(heaps, device, &desc);
    if (whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
    D3D12_RESOURCE_ALLOCATION_INFO info = whole;
    // A move stays in the pool of the heap it leaves: a texture that went to another pool when
    // the 4 KiB pool had no room is moved there, not back to the 4 KiB pool.
    const bool small_pool_ok = grow < 2 || pool_of(away) == POOL_SMALL;
    if (smallCandidate && small_pool_ok && on_4k(heaps, device, &desc, &info)) {
        *bytes = info.SizeInBytes;
        // (Not named `small`: the Windows headers define that as `char`.)
        const HRESULT on_4k_hr =
            place(heaps, device, &desc, &info, true, transient != 0, state, grow, away, more_than, texture, how);
        if (SUCCEEDED(on_4k_hr)) {
            *how += 4;
            *saved = whole.SizeInBytes - info.SizeInBytes;
            return S_OK;
        }
        // A move whose piece would land in no fuller heap of its pool tries no other pool.
        if (on_4k_hr == NOT_FULLER) return on_4k_hr;
        desc.Alignment = 0;
    }
    *bytes = whole.SizeInBytes;
    return place(heaps, device, &desc, &whole, false, transient != 0, state, grow, away, more_than, texture, how);
}

// A title's own read-only texture in barrier `layout`, placed as `larp_d3d12ma_texture` places one
// with `grow` 0 or 1 (`bytes`, `how`, `saved` as its), in an allocator of its own (the packer moves
// only the layer's textures). Made committed, each such texture was an allocation of the graphics
// kernel's, paged in on its own: vodka #4800 traced those page-ins holding the card driver's lock
// for 40-50 ms while the title streamed, with the present waiting behind it.
extern "C" HRESULT larp_d3d12ma_title_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                                 INT32 layout, int grow, BOOL smallCandidate, ID3D12Resource** texture,
                                                 UINT64* bytes, UINT32* how, UINT64* saved) noexcept {
    *texture = nullptr;
    *how = 0;
    *saved = 0;
    *bytes = 0;
    if (layout < 0 || grow >= 2) return E_INVALIDARG;
    try {
        D3D12_RESOURCE_DESC desc = *asked;
        const D3D12_RESOURCE_ALLOCATION_INFO whole = allocation_info(heaps, device, &desc);
        if (whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
        D3D12_RESOURCE_ALLOCATION_INFO info = whole;
        if (smallCandidate && on_4k(heaps, device, &desc, &info)) {
            *bytes = info.SizeInBytes;
            if (SUCCEEDED(place(heaps, device, &desc, &info, true, false, D3D12_RESOURCE_STATE_COMMON, grow, 0, 0,
                                texture, how, layout))) {
                *how += 4;
                *saved = whole.SizeInBytes - info.SizeInBytes;
                return S_OK;
            }
            desc.Alignment = 0;
        }
        *bytes = whole.SizeInBytes;
        return place(heaps, device, &desc, &whole, false, false, D3D12_RESOURCE_STATE_COMMON, grow, 0, 0, texture, how,
                     layout);
    } catch (...) {
        if (*texture) {
            (*texture)->Release();
            *texture = nullptr;
        }
        return E_FAIL;
    }
}

// The bytes of the allocator's heaps of the card's own memory, and those of them in pieces taken (the
// allocator's own counts; no pass over its heaps).
extern "C" void larp_d3d12ma_bytes(Heaps* heaps, UINT64* all, UINT64* taken) noexcept {
    D3D12MA::Budget own = {};
    heaps->allocator->GetBudget(&own, nullptr);
    *all = own.Stats.BlockBytes;
    *taken = own.Stats.AllocationBytes;
}

// Where a texture of `larp_d3d12ma_texture`'s lies: its heap (as a number), the bytes taken in that
// heap, the heap's own size, and its own piece's bytes. 2: in a heap of its own that is no pool's
// (nothing moves there, but it goes back with the texture). 0: not ours, or no packer. `fuller`: another heap of its pool holds more and has
// the room of its piece left (that room may be in pieces: a move may still find none).
extern "C" int larp_d3d12ma_where(Heaps* heaps, ID3D12Resource* texture, UINT64* heap, UINT64* used, UINT64* size,
                                  UINT64* len, int* fuller) noexcept {
    if (fuller) *fuller = 0;
    // Without the packer a texture's private data is its piece, not a `Holder`, and nothing is counted.
    if (!heaps->compact) return 0;
    IUnknown* data = nullptr;
    UINT bytes = sizeof(data);
    if (FAILED(texture->GetPrivateData(PIECE, &bytes, &data)) || !data) return 0;
    Holder* holder = static_cast<Holder*>(data);
    int pooled = 0;
    // Only the lock can throw here: then the texture is reported as not placed in a pool (no move).
    if (holder->pooled) try {
        const bool own = holder->pool < 0;
        const UINT64 block = own ? holder->size : heaps->block_sizes[holder->pool];
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(holder->heap);
        *heap = reinterpret_cast<UINT64>(holder->heap);
        *used = it == USE.end() ? 0 : it->second.used;
        *size = holder->size;
        *len = holder->len;
        pooled = own ? 2 : 1;
        if (fuller && !own && any_fuller(holder->heap, holder->pool, *used, holder->len, block)) *fuller = 1;
    } catch (...) {
        pooled = 0;
        if (fuller) *fuller = 0;
    }
    data->Release();
    return pooled;
}

// The pools' heaps: their count and bytes (a pass over them, for a line said now and then). What
// `larp_d3d12ma_bytes` counts beyond these bytes is in heaps of one texture.
extern "C" void larp_d3d12ma_blocks(Heaps* heaps, UINT64* count, UINT64* bytes) noexcept {
    *count = 0;
    *bytes = 0;
    for (D3D12MA::Pool* pool : heaps->pools) {
        D3D12MA::Statistics s = {};
        pool->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
    }
}

// Reclaim empty spares from the custom texture pools. Counts only whole heaps released.
extern "C" void larp_d3d12ma_trim_empty(Heaps* heaps, UINT64* count, UINT64* bytes) noexcept {
    *count = 0;
    *bytes = 0;
    for (D3D12MA::Pool* pool : heaps->pools) {
        const UINT64 freed = pool->TrimEmptyBlock();
        *count += freed != 0;
        *bytes += freed;
    }
}

// Whether a pool with `free` bytes free in its heaps, of `block` each, wants to keep the empty heap it
// may have: its other heaps then hold under two heaps' room, and the next texture could need the
// empty one, or a heap made in the middle of a frame.
static bool wants_spare(UINT64 free, UINT64 block) noexcept { return free < 3 * block; }

// Gives back the empty heap of each pool in `which` (a bit a pool) that does not want it
// (`wants_spare`), or with `all` of each that has one. Never the targets' pool: their heaps are no cache's.
extern "C" void larp_d3d12ma_trim_spares(Heaps* heaps, UINT32 which, int all, UINT64* count, UINT64* bytes) noexcept {
    *count = 0;
    *bytes = 0;
    for (int i = 0; i < (int)POOLS; ++i) {
        if (i == (int)POOL_TARGET || !(which >> i & 1)) continue;
        D3D12MA::Statistics s = {};
        heaps->pools[i]->GetStatistics(&s);
        if (!all && wants_spare(s.BlockBytes - s.AllocationBytes, heaps->block_sizes[i])) continue;
        const UINT64 freed = heaps->pools[i]->TrimEmptyBlock();
        *count += freed != 0;
        *bytes += freed;
    }
}

// The empty heap the pool keeps for its next texture, which `larp_d3d12ma_heap_used` cannot tell from
// one that went back; 0: none.
extern "C" UINT64 larp_d3d12ma_spare(Heaps* heaps, UINT32 pool) noexcept {
    if (pool >= (UINT32)POOLS) return 0;
    return static_cast<UINT64>(reinterpret_cast<std::uintptr_t>(heaps->pools[pool]->EmptyHeap()));
}

// The heap is being emptied (`on`) or no more: while it is, no move lands in it (`lands_fuller`).
// Its pool; -1 with nothing counted in it (or the lock threw).
extern "C" int larp_d3d12ma_leaving(UINT64 heap, int on) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(heap)));
        if (it == USE.end()) return -1;
        it->second.leaving = on != 0;
        return it->second.pool;
    } catch (...) {
        return -1;
    }
}

// The bytes counted in a heap: 0 once it is empty or gone (a heap made since at its address counts
// as it; `UINT64_MAX` if the lock threw).
extern "C" UINT64 larp_d3d12ma_heap_used(UINT64 heap) noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        auto it = USE.find(reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(heap)));
        return it == USE.end() ? 0 : it->second.used;
    } catch (...) {
        return UINT64_MAX;
    }
}

// #3662's sample of the pools for `crate::ahead`'s line, in upstream's three groups: textures that
// are no targets (here the medium, large and xlarge pools and their transient twins), targets, and
// textures on 4 KiB (small). A pass over each pool's heaps under its lock, off the placing threads.
extern "C" void larp_d3d12ma_pool_blocks(Heaps* heaps, UINT64 count[3], UINT64 bytes[3]) noexcept {
    for (int g = 0; g < 3; ++g) {
        count[g] = 0;
        bytes[g] = 0;
    }
    for (int i = 0; i < (int)POOLS; ++i) {
        const int g = i == (int)POOL_TARGET ? 1 : i == (int)POOL_SMALL ? 2 : 0;
        D3D12MA::Statistics s = {};
        heaps->pools[i]->GetStatistics(&s);
        count[g] += s.BlockCount;
        bytes[g] += s.BlockBytes;
    }
}

// The transient pools' heaps (`transient_of`): their count and bytes, for the startup and budget lines.
extern "C" void larp_d3d12ma_transient_blocks(Heaps* heaps, UINT64* count, UINT64* bytes) noexcept {
    *count = 0;
    *bytes = 0;
    for (int i : { (int)POOL_MEDIUM_TRANSIENT, (int)POOL_LARGE_TRANSIENT, (int)POOL_XLARGE_TRANSIENT }) {
        D3D12MA::Statistics s = {};
        heaps->pools[i]->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
    }
}

// Pool `index`'s heaps: their count and bytes, and the pieces taken from them (for the tests of the
// routing above, which assert the pool a texture lands in).
extern "C" void larp_d3d12ma_pool_stats(Heaps* heaps, UINT32 index, UINT64* count, UINT64* bytes, UINT64* pieces) noexcept {
    *count = 0;
    *bytes = 0;
    *pieces = 0;
    if (index >= POOLS) return;
    D3D12MA::Statistics s = {};
    heaps->pools[index]->GetStatistics(&s);
    *count = s.BlockCount;
    *bytes = s.BlockBytes;
    *pieces = s.AllocationCount;
}

// Releases the pools and the allocator `larp_d3d12ma_create` made, with their heaps; every texture
// placed in them must be released first (each holds its piece). The layer keeps its allocator for
// the run; this is for the tests, which make one per case.
extern "C" void larp_d3d12ma_destroy(Heaps* heaps) noexcept {
    if (!heaps) return;
    for (D3D12MA::Pool* pool : heaps->pools)
        if (pool) pool->Release();
    if (heaps->allocator) heaps->allocator->Release();
    delete heaps->allocation_cache;
    delete heaps;
}

// Tests only: how many heaps have bytes counted (-1: the lock threw).
extern "C" int larp_d3d12ma_test_counted() noexcept {
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        return static_cast<int>(USE.size());
    } catch (...) {
        return -1;
    }
}

// Tests only: which heaps a move's piece may land in (`lands_fuller`), on made-up heaps. A bit a case
// that held (63: all): a fuller other heap of the pool yes; the heap left no; an emptier or equal heap
// no; a heap with nothing counted no; a fuller heap of another pool no (the only fuller one there is);
// a fuller heap of the pool when the heap left is of another pool no.
extern "C" int larp_d3d12ma_test_lands_fuller() noexcept {
    auto at = [](std::uintptr_t a) { return reinterpret_cast<ID3D12Heap*>(a); };
    ID3D12Heap* const left = at(0x2000);
    ID3D12Heap* const fuller = at(0x3000);
    ID3D12Heap* const emptier = at(0x4000);
    ID3D12Heap* const none = at(0x5000);
    ID3D12Heap* const other_pool = at(0x6000);
    ID3D12Heap* const left_small = at(0x7000);
    const UINT64 away = reinterpret_cast<UINT64>(left);
    // Put in directly, not by `count`: the count fault test may be failing the next count meanwhile.
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        USE[left] = Use{8 << 20, 0};
        USE[fuller] = Use{40 << 20, 0};
        USE[emptier] = Use{8 << 20, 0};
        USE[other_pool] = Use{40 << 20, 2};
        USE[left_small] = Use{8 << 20, 2};
    } catch (...) {
        return 0;
    }
    const bool yes = lands_fuller(fuller, 0, away, 8 << 20, 64 << 20);
    const bool not_left = !lands_fuller(left, 0, away, 8 << 20, 64 << 20);
    const bool not_emptier = !lands_fuller(emptier, 0, away, 8 << 20, 64 << 20);
    const bool not_none = !lands_fuller(none, 0, away, 8 << 20, 64 << 20);
    // The only fuller heap is of another pool: asked of the left heap's pool, the piece is in
    // `emptier`, and `other_pool` changes nothing; asked of the other pool, the texture's pool differs.
    const bool not_other_pool = !lands_fuller(emptier, 0, away, 8 << 20, 64 << 20) &&
                                !lands_fuller(other_pool, 2, away, 8 << 20, 64 << 20);
    // A texture of the 4 KiB pool's heap whose piece is asked of the other pool (its own had no room).
    const bool not_across = !lands_fuller(fuller, 0, reinterpret_cast<UINT64>(left_small), 8 << 20, 64 << 20);
    uncount(left, 8 << 20);
    uncount(fuller, 40 << 20);
    uncount(emptier, 8 << 20);
    uncount(other_pool, 40 << 20);
    uncount(left_small, 8 << 20);
    return (yes ? 1 : 0) | (not_left ? 2 : 0) | (not_emptier ? 4 : 0) | (not_none ? 8 : 0) |
           (not_other_pool ? 16 : 0) | (not_across ? 32 : 0);
}

// Tests only: a count past a heap's size is never room. A bit a case that held (31: all): `has_room`
// does not wrap for a count past the size; it has room to the byte and not a byte more; a heap whose
// count stayed after it went (a failed `uncount`), counted again at the same address past its size,
// is no fuller heap for a texture to move to (`any_fuller`); a heap rightly counted beside it still
// is; and a move's piece may land in that one only (`lands_fuller`).
extern "C" int larp_d3d12ma_test_over_count() noexcept {
    auto at = [](std::uintptr_t a) { return reinterpret_cast<ID3D12Heap*>(a); };
    const UINT64 block = 64 << 20;
    ID3D12Heap* const left = at(0x8000);
    ID3D12Heap* const stale = at(0x9000);
    ID3D12Heap* const good = at(0xa000);
    const bool no_wrap = !has_room(block, block + 1, 1) && !has_room(block, UINT64_MAX, 1);
    const bool exact = has_room(block, 60 << 20, 4 << 20) && !has_room(block, 60 << 20, (4 << 20) + 1);
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        USE[left] = Use{8 << 20, 0};
        // What a failed `uncount` left of a heap that went.
        USE[stale] = Use{40 << 20, 0};
    } catch (...) {
        return 0;
    }
    // A new heap at that address has a piece counted: 80 MB in a heap of 64.
    if (!count(stale, 40 << 20, 0)) return 0;
    bool not_fuller = false, with_good = false;
    try {
        std::lock_guard<std::mutex> g(USE_LOCK);
        not_fuller = USE[stale].used > block && !any_fuller(left, 0, 8 << 20, 1 << 20, block);
        USE[good] = Use{40 << 20, 0};
        with_good = any_fuller(left, 0, 8 << 20, 1 << 20, block);
    } catch (...) {
        return 0;
    }
    const UINT64 away = reinterpret_cast<UINT64>(left);
    const bool landed = !lands_fuller(stale, 0, away, 8 << 20, block) && lands_fuller(good, 0, away, 8 << 20, block);
    uncount(left, 8 << 20);
    uncount(stale, 80 << 20);
    uncount(good, 40 << 20);
    return (no_wrap ? 1 : 0) | (exact ? 2 : 0) | (not_fuller ? 4 : 0) | (with_good ? 8 : 0) | (landed ? 16 : 0);
}

// Tests only: the counts' failure path. A count made to fail as an allocation would must return
// (no exception), count nothing, and leave the next count and its taking off working.
extern "C" int larp_d3d12ma_test_count_fault() noexcept {
    ID3D12Heap* const heap = reinterpret_cast<ID3D12Heap*>(static_cast<std::uintptr_t>(0x1000));
    auto counted = [&]() noexcept -> bool {
        try {
            std::lock_guard<std::mutex> g(USE_LOCK);
            return USE.find(heap) != USE.end();
        } catch (...) {
            return true;
        }
    };
    FAIL_NEXT_COUNT = true;
    const bool failed = !count(heap, 4096, 0);
    const bool none = !counted();
    const bool then = count(heap, 4096, 0) && counted();
    uncount(heap, 4096);
    const bool gone = !counted();
    // A bit for each step that held (15: all), so that a failing test says which.
    return (failed ? 1 : 0) | (none ? 2 : 0) | (then ? 4 : 0) | (gone ? 8 : 0);
}

// For the tests of `larp_gpu::texheap`, with no device: a virtual block (the allocator's same
// metadata as a heap's) cut into `pieces` pieces of `piece` bytes of which every other one is given
// back. Half of it is free, and no free range is larger than one piece: a heap as a long session
// leaves it.
extern "C" D3D12MA::VirtualBlock* larp_d3d12ma_test_heap(UINT32 pieces, UINT64 piece) {
    D3D12MA::VIRTUAL_BLOCK_DESC desc = {};
    desc.Size = pieces * piece;
    D3D12MA::VirtualBlock* heap = nullptr;
    if (FAILED(D3D12MA::CreateVirtualBlock(&desc, &heap))) return nullptr;
    D3D12MA::VIRTUAL_ALLOCATION_DESC one = {};
    one.Size = piece;
    one.Alignment = piece;
    std::vector<D3D12MA::VirtualAllocation> taken(pieces);
    for (UINT32 i = 0; i < pieces; ++i) heap->Allocate(&one, &taken[i], nullptr);
    for (UINT32 i = 0; i < pieces; i += 2) heap->FreeAllocation(taken[i]);
    return heap;
}

// Asks the test's heap `rounds` times for `bytes` on `align` and gives each piece back; how many
// of the requests it refused.
extern "C" UINT32 larp_d3d12ma_test_ask(D3D12MA::VirtualBlock* heap, UINT64 bytes, UINT64 align, UINT32 rounds) {
    D3D12MA::VIRTUAL_ALLOCATION_DESC one = {};
    one.Size = bytes;
    one.Alignment = align;
    UINT32 refused = 0;
    for (UINT32 i = 0; i < rounds; ++i) {
        D3D12MA::VirtualAllocation taken = {};
        if (FAILED(heap->Allocate(&one, &taken, nullptr))) ++refused;
        else heap->FreeAllocation(taken);
    }
    return refused;
}

// A virtual block filled end to end with `count` pieces of `sizes` bytes, in that order, of which
// those with their bit set in `holes` are given back: a heap with free ranges of chosen sizes at
// chosen offsets and no free end.
extern "C" D3D12MA::VirtualBlock* larp_d3d12ma_test_heap_of(const UINT64* sizes, UINT32 count, UINT32 holes) {
    D3D12MA::VIRTUAL_BLOCK_DESC desc = {};
    for (UINT32 i = 0; i < count; ++i) desc.Size += sizes[i];
    D3D12MA::VirtualBlock* heap = nullptr;
    if (FAILED(D3D12MA::CreateVirtualBlock(&desc, &heap))) return nullptr;
    std::vector<D3D12MA::VirtualAllocation> taken(count);
    for (UINT32 i = 0; i < count; ++i) {
        D3D12MA::VIRTUAL_ALLOCATION_DESC one = {};
        one.Size = sizes[i];
        one.Alignment = 1;
        heap->Allocate(&one, &taken[i], nullptr);
    }
    for (UINT32 i = 0; i < count; ++i) {
        if (holes >> i & 1) heap->FreeAllocation(taken[i]);
    }
    return heap;
}

// Asks the test's heap once for `bytes` on `align` with the allocator's strategy `flags` and gives
// the piece back: the offset it was placed at, or `UINT64_MAX` if the heap refused.
extern "C" UINT64 larp_d3d12ma_test_place(D3D12MA::VirtualBlock* heap, UINT64 bytes, UINT64 align, UINT32 flags) {
    D3D12MA::VIRTUAL_ALLOCATION_DESC one = {};
    one.Size = bytes;
    one.Alignment = align;
    one.Flags = (D3D12MA::VIRTUAL_ALLOCATION_FLAGS)flags;
    D3D12MA::VirtualAllocation taken = {};
    UINT64 offset = UINT64_MAX;
    if (FAILED(heap->Allocate(&one, &taken, &offset))) return UINT64_MAX;
    heap->FreeAllocation(taken);
    return offset;
}

extern "C" void larp_d3d12ma_test_heap_free(D3D12MA::VirtualBlock* heap) {
    heap->Clear();
    heap->Release();
}
