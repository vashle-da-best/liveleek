// The flat light in place of the title's 34fb51b8a0312e82 (crate::pathlite):
// every picture that program leaves for the frame, with one level of light
// for all of the scene and no ray, no history and no filter.
//
// It runs with that program's own root signature, tables and heap, so it
// reads its pictures as shaders/replace/34fb51b8a0312e82.compute.hlsl does,
// and writes in the same way: the words of integer pictures as the bits of a
// float. What is written where, and what is left alone, is that file's.
//
// Compiled ahead into flat.dxil (view heaps of 1,000,000) and flat-wide.dxil
// (2,097,152). After a change here:
//   dxc -nologo -T cs_6_6 -E main -HV 2021 -O3 -Qstrip_debug -Qstrip_reflect -DLARP_VIEW_HEAP_SIZE=1000000u
//     -Fo flat.dxil flat.hlsl
// the same with 2097152u into flat-wide.dxil, and SHIPPED_SOURCE in tests.rs.

static const uint NULL_VIEW_SLOT = LARP_VIEW_HEAP_SIZE - 1u;
// The view of all of the title's memory, behind the title's own slots.
static const uint HEAP_VIEW_SLOT = NULL_VIEW_SLOT - (1u << 17u) - (1u << 18u);
static const uint SHIFT_MAX_SLOT = 2097151u;
static const uint RAW_MAX_OFFSET = 2147483584u;

// The light as the title stores it is the scene's times the second word of
// its exposure pair, and the pair are inverses. The first word is 256 by day
// and 3 to 6 at night in eleven saved frames, while the stored picture's
// middle goes from about 1.5 to 0.002: a level that is right by day would
// light the night up a hundredfold. This share of the first word is 0.5 by
// day and about 0.01 at night.
// As the light is multiplied by that word again where it is read, the scene's
// goes with its square: if the word follows the picture's brightness, a drift
// of that comes out stronger than with the title's light. No weaker rule fits
// the saved frames (theirs falls faster than the word itself), so exposure is
// not to be judged by this picture; the card's times do not depend on it.
static const float LEVEL = 1.0f / 512.0f;
static const float MOST = 256.0f;

cbuffer UserData : register(b0, space0)
{
    uint4 ud[2];
};
ByteAddressBuffer t_tables : register(t252, space1);
ByteAddressBuffer t_shifts : register(t253, space1);

ByteAddressBuffer open_constants(uint w, out uint base)
{
    bool hi = (w >> 31u) != 0u;
    base = select(hi, w << 4u, 0u);
    ByteAddressBuffer b = ResourceDescriptorHeap[min(select(hi, HEAP_VIEW_SLOT, w), NULL_VIEW_SLOT)];
    return b;
}

ByteAddressBuffer open_raw(uint w, out uint base)
{
    bool hi = (w >> 31u) != 0u;
    base = select(hi, w << 4u, t_shifts.Load(min(w, SHIFT_MAX_SLOT) << 2u));
    ByteAddressBuffer b = ResourceDescriptorHeap[min(select(hi, HEAP_VIEW_SLOT, w), NULL_VIEW_SLOT)];
    return b;
}

uint at(uint base, uint off)
{
    uint sum = base + off;
    return min(select(sum < base, off, sum), RAW_MAX_OFFSET);
}

float4 texel(uint slot, uint2 p)
{
    Texture2D<float4> t = ResourceDescriptorHeap[min(slot, NULL_VIEW_SLOT)];
    return t.Load(int3(p, 0));
}

void store(uint slot, uint2 p, float4 v)
{
    RWTexture2D<float4> t = ResourceDescriptorHeap[min(slot, NULL_VIEW_SLOT)];
    t[p] = v;
}

uint pack_rgb9e5(float3 rgb)
{
    float3 c = min(max(rgb, 0.0f), 65408.0f);
    float most = max(1.52587891e-05f, max(c.x, max(c.y, c.z)));
    uint e = (asuint(most) + 125845504u) & 2139095040u;
    float bias = asfloat(e);
    uint r = asuint(bias + c.x) & 511u;
    uint g = asuint(bias + c.y);
    uint b = asuint(bias + c.z);
    return ((e << 4u) + 268435456u) | (b << 18u) | (g << 9u) | r;
}

float3 decode_facing(float3 texel)
{
    uint3 n8 = uint3(255.0f * texel);
    uint n24 = n8.x | (n8.y << 8u) | (n8.z << 16u);
    float2 e = mad(0.000488400517f, float2(n24 & 4095u, (n24 >> 12u) & 4095u), -1.0f);
    float z = 1.0f - abs(e.x) - abs(e.y);
    float t = saturate(-z);
    return normalize(float3(e + select(e >= 0.0f, -t, t), z));
}

float2 encode_facing(float3 n)
{
    float l = 1.0f / (abs(n.x) + abs(n.y) + abs(n.z));
    float2 e = n.xy * l;
    float t = saturate(-n.z * l);
    e += select(e >= 0.0f, t, -t);
    return e * 0.5f + 0.5f;
}

// 8x8, two of the title's groups of 8x4: the layer sends half as many down.
[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    const uint2 p = id.xy;
    const uint t0 = (ud[1].x >> 5u) << 2u;
    const uint t1 = (ud[1].y >> 5u) << 2u;

    // The words of the lists are the same for every pixel and read before
    // any branch: none waits for one later, and every lane has them.
    // (Table 0, bytes 736, 1792, 1856, 2752, 3840, 3936.)
    const uint exposure_w = t_tables.Load(t0 + 92u);
    const uint tile_w = t_tables.Load(t0 + 224u);
    const uint kinds_w = t_tables.Load(t0 + 232u);
    const uint depth_w = t_tables.Load(t0 + 344u);
    const uint tone_w = t_tables.Load(t0 + 480u);
    const uint tile_c_w = t_tables.Load(t0 + 492u);
    // (Table 1, bytes 0 camera, 64 facing, 192 roughness, 256 what is wanted, 320 last frame's word, 896 the constants.)
    const uint camera_w = t_tables.Load(t1);
    const uint facing_w = t_tables.Load(t1 + 8u);
    const uint rough_w = t_tables.Load(t1 + 24u);
    const uint wants_w = t_tables.Load(t1 + 32u);
    const uint half_w = t_tables.Load(t1 + 40u);
    const uint main_w = t_tables.Load(t1 + 112u);
    const uint4 out_a = t_tables.Load4(t1 + 64u); // bytes 512 distance, 544 kind, 576 facing, 608 shine packed
    const uint4 out_b = t_tables.Load4(t1 + 80u); // 640 through packed, 672 plain, 704 light plain, 736 packed
    const uint3 out_c = t_tables.Load3(t1 + 96u); // 768 shine always plain, 800 shine plain, 832 the half-size word

    uint main_base, camera_base, tile_base, exposure_base, tone_base;
    ByteAddressBuffer main_c = open_constants(main_w, main_base);
    ByteAddressBuffer camera = open_raw(camera_w, camera_base);
    ByteAddressBuffer tile_c = open_constants(tile_c_w, tile_base);
    ByteAddressBuffer exposure = open_raw(exposure_w, exposure_base);
    ByteAddressBuffer tone = open_constants(tone_w, tone_base);

    float2 last = asfloat(main_c.Load2(at(main_base, 16u))) - 1.0f;
    if ((float(p.x) > last.x) | (float(p.y) > last.y))
        return;
    const uint pack_light = main_c.Load(at(main_base, 44u));
    const uint2 tiles = tile_c.Load2(at(tile_base, 2520u));

    // Nothing there, or a tile of 16x16 the title asks to be left out.
    float depth = texel(depth_w, p).x;
    bool empty = depth == 0.0f;
    if (tiles.x != 0u && tiles.y != 0u)
        empty = empty | (asuint(texel(tile_w, p >> 4u).x) != 0u);
    if (empty)
    {
        store(select(pack_light != 0u, out_b.w, out_b.z), p, 0.0f);
        store(select(pack_light != 0u, out_b.x, out_b.y), p, 0.0f);
        store(out_a.x, p, asfloat(camera.Load(at(camera_base, 56u))).xxxx);
        store(out_a.z, p, 0.0f);
        return;
    }

    float3 N = decode_facing(texel(facing_w, p).xyz);
    uint rough = asuint(texel(rough_w, p).x) >> 4u & 7u;
    uint kinds = asuint(texel(kinds_w, p).y);
    uint wants = asuint(texel(wants_w, p).y);
    bool shine = (wants & 4u) != 0u;
    bool through = (wants & 8u) != 0u;

    float3 light = (clamp(asfloat(exposure.Load(at(exposure_base, 0u))), 0.0f, MOST) * LEVEL).xxx;
    const uint pack_shine = tone.Load(at(tone_base, 672u));

    const float4 packed_light = asfloat(pack_rgb9e5(light)).xxxx;
    const float4 plain_light = float4(light, 0.0f);
    if (pack_light != 0u)
        store(out_b.w, p, packed_light);
    else
        store(out_b.z, p, plain_light);

    float2 c = asfloat(camera.Load2(at(camera_base, 8u)));
    float z = c.x / ((c.y + 1.0f) - depth);
    store(out_a.x, p, select(shine, -z, z).xxxx);
    store(out_a.z, p, float4(encode_facing(N), 0.0f, 0.0f));

    // One frame behind it: the title's own light, when it runs again, soon
    // takes this one's place in its history.
    uint kind = select((kinds & 3u) == 1u, 1u,
        select((kinds & 7u) == 2u, 2u, select((kinds & 7u) == 3u || (kinds & 64u) != 0u, 3u, 0u)));
    uint word = (kind << 6u) | ((uint)(0.428571463f * (float)rough) << 4u) | 1u;
    store(out_a.y, p, asfloat(word).xxxx);

    if (shine)
    {
        if (pack_shine != 0u)
            store(out_a.w, p, packed_light);
        else
            store(out_c.y, p, plain_light);
        store(out_c.x, p, plain_light);
    }
    if (pack_shine != 0u)
        store(out_b.x, p, select(through, packed_light, 0.0f));
    else
        store(out_b.y, p, select(through, plain_light, 0.0f));

    // The half-size word is the title's probes' own and no light: last
    // frame's is carried over.
    if (((p.x | p.y) & 1u) == 0u)
        store(out_c.z, p >> 1u, texel(half_w, p >> 1u));
}
