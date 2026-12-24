// The title's motion vectors that lead to the wrong side of the picture
// (crate::dlssfg::vectors). A vector is the place of a surface in the frame
// before less its place now, and the title divides the earlier clip position by
// its w without a look at that w's sign. A surface that was behind the camera
// has a w below 0, and its earlier place comes out mirrored through the middle
// of the picture: frame generation then carries its colour over there.
//
// The sign itself is gone here. What is left: seen from the camera of the frame
// before, the place the surface has now (by depth and the two cameras) and the
// place its vector names lie in two directions. For a surface that was in front
// of the camera the angle between them is how far it moved across the view; past
// Sideways it would have had to move by nearly its own distance within one
// frame. A surface that stands still has no angle at all, however fast the
// camera turns.
//
// What goes along with the camera (hands, the inside of one's own car) has such
// an angle too where the camera moves by its distance in a frame, and so has the
// whole picture after a cut whose vectors are 0. Their vectors are short on the
// screen, and a mirrored one never is: so a vector that turns the view by less
// than Short is left alone.
//
// The title marks what holds no picture at all (the bars of its films) with
// Mark in both parts, read from a saved frame. That is no place either: it is
// left as it is and not counted.
//
// t0: depth. u0: the vectors, in place. u1: the counts (Counts in vectors.rs).

Texture2D<float> Depth : register(t0);
RWTexture2D<float4> Vectors : register(u0);
RWByteAddressBuffer Counted : register(u1);

// Write the repaired vectors, not only count.
#define REPAIR 1

static const float Mark = -10000.0;

cbuffer Constants : register(b0)
{
    // This frame's clip space to the one before's; vectors are rows.
    row_major float4x4 ClipToEarlier;
    uint2 Size;       // the vectors in use
    uint2 DepthSize;  // the depth in use
    float2 Scale;     // a vector to pixels of its texture
    float2 Tangents;  // of half the field of view, across and up
    uint Flags;
    float Sideways;   // the squared cosine of the angle
    float Away;       // how far a repaired vector leads, in widths of the picture
    float Short;      // the squared cosine of the angle a wrong vector spans at least
};

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= Size.x || id.y >= Size.y)
        return;
    float4 held = Vectors[id.xy];
    if (all(held.xy == Mark))
        return;
    // By their bits: the compiler may take it that no value is "not a number".
    uint2 bits = asuint(held.xy) & 0x7fffffff;
    bool nan = any(bits > 0x7f800000);
    bool endless = !nan && any(bits == 0x7f800000);

    float2 size = float2(Size);
    float2 at = (float2(id.xy) + 0.5) / size;
    float2 ndc = float2(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0);
    float depth = Depth[min(uint2(at * float2(DepthSize)), DepthSize - 1)];
    float4 still = mul(float4(ndc, depth, 1.0), ClipToEarlier);

    float2 pixels = held.xy * Scale;
    float2 leads = ndc + pixels * float2(2.0, -2.0) / size;
    // Both as directions from the earlier camera, forward positive.
    float3 now = float3(still.xy * Tangents, still.w);
    float3 before = float3(leads * Tangents, 1.0);
    float along = dot(now, before);
    float3 here = float3(ndc * Tangents, 1.0);
    float spans = dot(here, before);
    bool wrong = !nan && !endless
        && (along <= 0.0 || along * along < Sideways * dot(now, now) * dot(before, before))
        && (spans <= 0.0 || spans * spans < Short * dot(here, here) * dot(before, before));

    if (!nan && !endless && any(abs(pixels) > size))
        Counted.InterlockedAdd(8, 1);
    if (!nan && !endless && !wrong)
        return;
    Counted.InterlockedAdd(wrong ? 0 : 12, 1);
    if (wrong && at.x < 0.5)
        Counted.InterlockedAdd(4, 1);
    if ((Flags & REPAIR) == 0)
        return;

    float2 repaired;
    if (nan)
    {
        // As a surface that stands still.
        repaired = still.w > 0.0 ? (still.xy / still.w - ndc) * float2(0.5, -0.5) * size : float2(0.0, 0.0);
    }
    else
    {
        // The surface came from the other end of the same line: it was past the
        // edge on its own side. (An endless vector has no such line; from the
        // middle outward then.)
        float2 from = endless ? (at - 0.5) * size : -pixels;
        repaired = from / max(length(from), 1e-3) * Away * size.x;
    }
    Vectors[id.xy] = float4(repaired / Scale, held.zw);
}
