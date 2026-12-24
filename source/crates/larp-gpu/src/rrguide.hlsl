// DLSS Ray Reconstruction's guides from the title's G-buffer (crate::rrguide).
// docs/ray-reconstruction.md says how the layout was found.
//
// t0: G-buffer target 0, albedo (RGBA8 sRGB; its alpha's low 5 bits are a material class).
// t1: G-buffer target 1: R = gloss, G/B/A = the shading normal as 24 bits (G the low byte):
//     x = bits 0-11, y = bits 12-23, each * (1/2047.5) - 1, octahedral.
// t2: G-buffer target 2: RGB = the specular reflectance F0 in colour, encoded (F0Of).
//     Null without CORRECTED.
// t3: the depth the title hands its upscaler. Null without CORRECTED.
// u0: normals (RGBA16F): the unit normal in .xyz, linear roughness (1 - gloss) in .w
//     (NGX DLSS.Roughness.Mode = packed).
// u1: diffuse albedo (RGBA16F, linear).
// u2: specular albedo (RGBA16F, linear).

Texture2D<float4> Albedo : register(t0);
Texture2D<float4> Gbuffer1 : register(t1);
Texture2D<float4> Gbuffer2 : register(t2);
Texture2D<float> Depth : register(t3);
RWTexture2D<float4> OutNormals : register(u0);
RWTexture2D<float4> OutDiffuse : register(u1);
RWTexture2D<float4> OutSpecular : register(u2);

// Flags. Target 0 is read through a UNORM view, so the sRGB curve is undone here.
#define DECODE_SRGB 1
// LARP_RR_GUIDES=1 with target 2, the depth and the camera there: the specular
// albedo of the surface as it is seen, and the sky's defaults. Without it, the
// guides as before that switch.
#define CORRECTED 2
// The far plane is at depth 0 (else at 1).
#define DEPTH_INVERTED 4

cbuffer Constants : register(b0)
{
    uint2 Size;
    uint Flags;
    uint Unused;
    // The direction from the surface to the camera, in the world's axes and not of
    // length one, is ViewStart + x * ViewAcross + y * ViewDown at the point (x, y)
    // of the picture, in pixels.
    float3 ViewStart;
    float Unused1;
    float3 ViewAcross;
    float Unused2;
    float3 ViewDown;
    float Unused3;
};

float3 SrgbToLinear(float3 c)
{
    float3 low = c / 12.92;
    float3 high = pow((c + 0.055) / 1.055, 2.4);
    return float3(c.x <= 0.04045 ? low.x : high.x, c.y <= 0.04045 ? low.y : high.y, c.z <= 0.04045 ? low.z : high.z);
}

// As the title's lighting passes unfold it (1407289e381df336, 78002af174ef11fc).
float3 NormalOf(float3 gba)
{
    uint3 b = (uint3)(gba * 255.0 + 0.5);
    uint bits = b.x | (b.y << 8) | (b.z << 16);
    float x = (float)(bits & 0xFFF) * (1.0 / 2047.5) - 1.0;
    float y = (float)((bits >> 12) & 0xFFF) * (1.0 / 2047.5) - 1.0;
    float z = 1.0 - abs(x) - abs(y);
    float t = saturate(-z);
    x += x >= 0.0 ? -t : t;
    y += y >= 0.0 ? -t : t;
    return normalize(float3(x, y, z));
}

// As the title's lighting passes decode it (1cd9bc634417a981); its vehicle shader
// writes the inverse, sqrt(1 - sqrt(1 - F0)), for each channel.
float3 F0Of(float3 x)
{
    float3 squared = x * x;
    return squared * (2.0 - squared);
}

// Karis' analytic fit of the split-sum specular term: what the guides before
// LARP_RR_GUIDES use.
float3 EnvBrdfApprox(float3 f0, float roughness, float nov)
{
    const float4 c0 = float4(-1.0, -0.0275, -0.572, 0.022);
    const float4 c1 = float4(1.0, 0.0425, 1.04, -0.04);
    float4 r = roughness * c0 + c1;
    float a004 = min(r.x * r.x, exp2(-9.28 * nov)) * r.x + r.y;
    float2 ab = float2(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// NVIDIA's approximation (DLSS-RR Integration Guide, appendix;
// from Ray Tracing Gems, chapter 32). `alpha` is the linear roughness squared.
// Its two divisors are above 0 for alpha and nov from 0 to 1.
float3 EnvBrdfApprox2(float3 f0, float alpha, float nov)
{
    nov = saturate(abs(nov));
    float4 x = float4(1.0, nov, nov * nov, nov * nov * nov);
    float4 y = float4(1.0, alpha, alpha * alpha, alpha * alpha * alpha);
    const float2x2 m1 = float2x2(0.99044, -1.28514, 1.29678, -0.755907);
    const float3x3 m2 = float3x3(1.0, 2.92338, 59.4188, 20.3225, -27.0302, 222.592, 121.563, 626.13, 316.627);
    const float2x2 m3 = float2x2(0.0365463, 3.32707, 9.0632, -9.04756);
    const float3x3 m4 = float3x3(1.0, 3.59685, -1.36772, 9.04401, -16.3174, 9.22949, 5.56589, 19.7886, -20.2123);
    float bias = dot(mul(m1, x.xy), y.xy) / dot(mul(m2, x.xyw), y.xyw);
    float scale = dot(mul(m3, x.xy), y.xy) / dot(mul(m4, x.xzw), y.xyw);
    // (NVIDIA's: a surface of no reflectance at all stays black.)
    bias *= saturate(f0.g * 50.0);
    return f0 * max(0.0, scale) + max(0.0, bias);
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= Size.x || id.y >= Size.y)
        return;
    bool corrected = (Flags & CORRECTED) != 0;
    if (corrected)
    {
        // By depth and not by an empty G-buffer: the title need not clear its targets,
        // and an earlier frame's surface may still be in them where the sky is.
        float depth = Depth[id.xy];
        if ((Flags & DEPTH_INVERTED) != 0 ? depth <= 0.0 : depth >= 1.0)
        {
            // NVIDIA's defaults for the sky: normal and roughness 0, diffuse albedo
            // 0.5, specular albedo 0.
            OutNormals[id.xy] = float4(0.0, 0.0, 0.0, 0.0);
            OutDiffuse[id.xy] = float4(0.5, 0.5, 0.5, 1.0);
            OutSpecular[id.xy] = float4(0.0, 0.0, 0.0, 1.0);
            return;
        }
    }
    float4 albedo = Albedo[id.xy];
    float4 g1 = Gbuffer1[id.xy];
    float3 diffuse = (Flags & DECODE_SRGB) != 0 ? SrgbToLinear(albedo.rgb) : albedo.rgb;
    float roughness = saturate(1.0 - g1.r);
    float3 normal = NormalOf(g1.gba);
    float3 specular;
    if (corrected)
    {
        float2 at = float2(id.xy) + 0.5;
        float3 view = normalize(ViewStart + at.x * ViewAcross + at.y * ViewDown);
        specular = EnvBrdfApprox2(F0Of(Gbuffer2[id.xy].rgb), roughness * roughness, dot(normal, view));
    }
    else
    {
        // Every surface as a dielectric (F0 = 0.04) seen at N.V = 0.5: wrong for metal
        // and at other angles.
        specular = EnvBrdfApprox(float3(0.04, 0.04, 0.04), roughness, 0.5);
    }
    OutNormals[id.xy] = float4(normal, roughness);
    OutDiffuse[id.xy] = float4(diffuse, 1.0);
    OutSpecular[id.xy] = float4(specular, 1.0);
}
