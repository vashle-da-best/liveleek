// The title's raw reflection rays for DLSS Ray Reconstruction
// (LARP_RR_RAW_REFLECTIONS; rrrays.rs says what each part is for).
//
// The layer's own buffers are read and written as unordered access only:
//   Rays   2 words a traced pixel: the ray's light as three halves, then
//          its place in its block (2 bits), which pixels of the block have a
//          reflection (4 bits) and whether there is a ray (1 bit).
//   Clean  1 word a pixel: the title's finished reflection, R9G9B9E5.
//   State  word 0: Rays are fresh; word 1: Clean is fresh. Written in the
//          order the card runs the passes, so a capture that did not run, or
//          ran for an earlier picture, is not taken for this one's.
//          Word 0 is REFUSED where the chain's constants name other sizes
//          than these passes were given.
//          For the log: words 2, 3 and 4 count the pictures given the rays,
//          those left as they were for want of a fresh capture, and those
//          for a refusal; words 5 to 8 are the sizes the constants named at
//          the last one (floats: the grid, the picture).

cbuffer Sizes : register(b0) {
    uint2 Traced;   // the rays' grid
    uint2 Full;     // the picture
    uint Scale;     // pixels of the picture a ray's block is wide: 1 or 2
    float Strength; // 0 to 1
    float Cap;      // the most light a weighted ray may bring (its brightest channel)
    float Smooth;   // surfaces of less roughness keep the title's reflection
    float Sky;      // the depth of the far plane
    uint Words;     // dump: how a texel is written
    uint2 Size;     // dump: the texture's size
};

RWByteAddressBuffer Rays : register(u0);
RWByteAddressBuffer Clean : register(u1);
RWByteAddressBuffer State : register(u2);

// The chain's constants (b17) as the title's own dispatch read them: the
// card's copy, for the title's memory need not have what the card has.
ByteAddressBuffer Constants : register(t8);

static const uint CANCELLED = 0x20000000;
static const uint REFUSED = 2;

bool finite3(float3 v) {
    return all((asuint(v) & 0x7F800000) != 0x7F800000);
}

#if defined(TAKE_RAYS) || defined(COUNT)
Texture2D<float4> Light : register(t0);
Texture2D<uint4> Record : register(t1);
Texture2D<uint4> Mask : register(t2);

struct Ray {
    uint record;
    float3 light;
    uint own;     // the pixel of its block it was traced for
    uint covered; // the block's pixels that have a reflection, a bit each
    bool live;
};

// The sizes the title's chain goes by: the grid, then the picture.
uint4 named() {
    return uint4(Constants.Load2(0), Constants.Load2(0x30));
}

// Whether they are the ones these passes were given (from the textures). By
// their bits: the title turns whole numbers into these floats.
bool sizes_agree() {
    return all(named() == asuint(float4(Traced, Full)));
}

Ray ray_of(uint2 block) {
    Ray ray;
    ray.record = Record[block].x;
    ray.light = Light[block].rgb;
    ray.own = Scale == 2 ? (ray.record >> 24) & 3 : 0;
    ray.covered = 0;
    for (uint i = 0; i < Scale * Scale; i++) {
        uint2 at = block * Scale + uint2(i & 1, i >> 1);
        if (all(at < Full)) {
            uint surface = Mask[at].g;
            ray.covered |= (surface != 0 && (surface & 4) == 0 ? 1u : 0u) << i;
        }
    }
    ray.live = ray.record != 0xFFFFFFFF && (ray.record & CANCELLED) == 0 && finite3(ray.light) && all(ray.light >= 0);
    return ray;
}
#endif

#ifdef TAKE_RAYS
[numthreads(8, 8, 1)]
void take_rays(uint3 id : SV_DispatchThreadID) {
    if (all(id.xy == 0)) {
        bool ours = sizes_agree();
        State.Store2(0, uint2(ours ? 1 : REFUSED, 0));
        if (!ours) {
            State.Store4(20, named());
        }
    }
    if (any(id.xy >= Traced)) {
        return;
    }
    Ray ray = ray_of(id.xy);
    uint3 h = f32tof16(ray.live ? min(ray.light, 65504.0) : 0);
    Rays.Store2((id.y * Traced.x + id.x) * 8,
                uint2(h.r | h.g << 16, h.b | ray.own << 16 | ray.covered << 18 | (ray.live ? 1u : 0u) << 22));
}
#endif

// How many blocks with a reflection have a ray to show for it, into the
// buffer bound in Rays' place: those blocks, and of them the ones with a
// live ray for a reflecting pixel, with a cancelled ray, with none. The
// first word is all ones where the chain's constants name other sizes.
#ifdef COUNT
groupshared uint Found[4];

[numthreads(8, 8, 1)]
void count(uint3 id : SV_DispatchThreadID, uint index : SV_GroupIndex) {
    if (index < 4) {
        Found[index] = 0;
    }
    GroupMemoryBarrierWithGroupSync();
    bool ours = sizes_agree();
    if (ours && all(id.xy < Traced)) {
        Ray ray = ray_of(id.xy);
        if (ray.covered != 0) {
            InterlockedAdd(Found[0], 1);
            if (ray.record == 0xFFFFFFFF) {
                InterlockedAdd(Found[3], 1);
            } else if ((ray.record & CANCELLED) != 0) {
                InterlockedAdd(Found[2], 1);
            } else if (ray.live && (ray.covered >> ray.own & 1) != 0) {
                InterlockedAdd(Found[1], 1);
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (index < 4 && Found[index] != 0) {
        Rays.InterlockedAdd(index * 4, Found[index]);
    }
    if (!ours && all(id.xy == 0)) {
        Rays.Store(0, 0xFFFFFFFF);
    }
}
#endif

#ifdef TAKE_CLEAN
RWTexture2D<uint> Packed : register(u4);

[numthreads(8, 8, 1)]
void take_clean(uint3 id : SV_DispatchThreadID) {
    if (all(id.xy == 0)) {
        State.Store(4, 1);
    }
    if (any(id.xy >= Full)) {
        return;
    }
    Clean.Store((id.y * Full.x + id.x) * 4, Packed[id.xy]);
}
#endif

#ifdef SWAP
Texture2D<float4> Colour : register(t0);
Texture2D<float4> Normals : register(t1);  // .w: roughness
Texture2D<float4> Specular : register(t2);
Texture2D<float> Depth : register(t3);
RWTexture2D<float4> Out : register(u4);

float3 unpacked(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2((float)(v >> 27) - 24.0);
}

[numthreads(8, 8, 1)]
void swap(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= Full)) {
        return;
    }
    float4 colour = Colour[id.xy];
    float4 result = colour;
    uint2 block = id.xy / Scale;
    if (all(State.Load2(0) == 1) && Strength > 0 && all(block < Traced)) {
        uint2 ray = Rays.Load2((block.y * Traced.x + block.x) * 8);
        uint own = (ray.y >> 16) & 3;
        uint covered = (ray.y >> 18) & 15;
        uint2 in_block = id.xy - block * Scale;
        uint here = in_block.x + in_block.y * 2;
        // A block with no ray of its own to show keeps the title's
        // reflection: its pixels were given their neighbours'.
        bool shown = (ray.y >> 22 & 1) != 0 && (covered >> own & 1) != 0 && (covered >> here & 1) != 0;
        if (shown && Normals[id.xy].w >= Smooth && Depth[id.xy] != Sky) {
            // The ray went to one of the block's reflecting pixels by
            // chance: it stands for them all, the others show black.
            float3 raw = 0;
            if (here == own) {
                raw = f16tof32(uint3(ray.x & 0xFFFF, ray.x >> 16, ray.y & 0xFFFF)) * countbits(covered);
                float most = max(raw.r, max(raw.g, raw.b));
                raw *= most > Cap ? Cap / most : 1.0;
            }
            float3 clean = unpacked(Clean.Load((id.y * Full.x + id.x) * 4));
            // What the reflection should be worth in the title's colour.
            // Where it is more than there is, the title dimmed it (its own
            // occlusion, fog): the ray then counts as much less, or the
            // block's pixels without a ray, which cannot go below black,
            // would leave its light on top.
            float3 weight = Strength * Specular[id.xy].rgb;
            float3 worth = weight * clean;
            float3 there = worth > colour.rgb ? max(colour.rgb, 0) / worth : 1;
            float kept = min(there.r, min(there.g, there.b));
            float3 change = kept * (weight * raw - worth);
            if (finite3(change)) {
                result.rgb = max(0, colour.rgb + change);
            }
        }
    }
    Out[id.xy] = result;
}
#endif

#ifdef CLEAR
[numthreads(1, 1, 1)]
void clear() {
    uint2 fresh = State.Load2(0);
    uint count = fresh.x == REFUSED ? 16 : all(fresh == 1) ? 8 : 12;
    State.Store(count, State.Load(count) + 1);
    State.Store2(0, uint2(0, 0));
}
#endif

// State's words for the log, into the buffer bound in Rays' place: read as
// unordered access like everything else here, so that no list has to know
// whether it used State before.
#ifdef TELL
[numthreads(1, 1, 1)]
void tell() {
    Rays.Store4(0, State.Load4(0));
    Rays.Store4(16, State.Load4(16));
    Rays.Store4(32, State.Load4(32));
}
#endif

// The save (LARP_RR_RAW_SAVE): a texture's texels or a buffer's words, 8
// bytes each, into the buffer bound in Rays' place.
#ifdef DUMP_FLOAT
#ifdef FROM_UAV
RWTexture2D<float4> From : register(u4);
#else
Texture2D<float4> From : register(t0);
#endif
[numthreads(8, 8, 1)]
void dump(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= Size)) {
        return;
    }
    float4 v = From[id.xy];
    uint4 h = f32tof16(v);
    // Words 1: the first two channels whole (depth); else four halves.
    Rays.Store2((id.y * Size.x + id.x) * 8, Words == 1 ? asuint(v.xy) : uint2(h.x | h.y << 16, h.z | h.w << 16));
}
#endif

#ifdef DUMP_UINT
#ifdef FROM_UAV
RWTexture2D<uint4> From : register(u4);
#else
Texture2D<uint4> From : register(t0);
#endif
[numthreads(8, 8, 1)]
void dump(uint3 id : SV_DispatchThreadID) {
    if (any(id.xy >= Size)) {
        return;
    }
    Rays.Store2((id.y * Size.x + id.x) * 8, From[id.xy].xy);
}
#endif

#ifdef DUMP_BUFFER
[numthreads(1, 1, 1)]
void dump(uint3 id : SV_DispatchThreadID) {
    Rays.Store2(id.x * 8, Constants.Load2(id.x * 8));
}
#endif
