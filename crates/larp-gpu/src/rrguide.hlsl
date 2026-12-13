// DLSS Ray Reconstruction's guides from the title's G-buffer (crate::rrguide).
// docs/ray-reconstruction.md says how the layout was found.
//
// t0: G-buffer target 0, albedo (RGBA8 sRGB; its alpha's low 5 bits are a material class).
// t1: G-buffer target 1: R = gloss, G/B/A = the shading normal as 24 bits (G the low byte):
//     x = bits 0-11, y = bits 12-23, each * (1/2047.5) - 1, octahedral.
// u0: normals (RGBA16F): the unit normal in .xyz, linear roughness (1 - gloss) in .w
//     (NGX DLSS.Roughness.Mode = packed).
// u1: diffuse albedo (RGBA16F, linear).
// u2: specular albedo (RGBA16F, linear).

Texture2D<float4> Albedo : register(t0);
Texture2D<float4> Gbuffer1 : register(t1);
RWTexture2D<float4> OutNormals : register(u0);
RWTexture2D<float4> OutDiffuse : register(u1);
RWTexture2D<float4> OutSpecular : register(u2);

cbuffer Constants : register(b0)
{
    uint2 Size;
    // 1: target 0 is read through a UNORM view, so the sRGB curve is undone here.
    uint DecodeSrgb;
    uint Unused;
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

// Karis' analytic fit of the split-sum specular term (the one NVIDIA's RR guide quotes).
float3 EnvBrdfApprox(float3 f0, float roughness, float nov)
{
    const float4 c0 = float4(-1.0, -0.0275, -0.572, 0.022);
    const float4 c1 = float4(1.0, 0.0425, 1.04, -0.04);
    float4 r = roughness * c0 + c1;
    float a004 = min(r.x * r.x, exp2(-9.28 * nov)) * r.x + r.y;
    float2 ab = float2(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= Size.x || id.y >= Size.y)
        return;
    float4 albedo = Albedo[id.xy];
    float4 g1 = Gbuffer1[id.xy];
    float3 diffuse = DecodeSrgb != 0 ? SrgbToLinear(albedo.rgb) : albedo.rgb;
    float roughness = saturate(1.0 - g1.r);
    float3 normal = NormalOf(g1.gba);
    // No metalness channel is known yet, and no view vector is computed here: a
    // dielectric's reflectance (F0 = 0.04) seen at N.V = 0.5. (WET CLAY: metals
    // and grazing angles are less exact.)
    float3 specular = EnvBrdfApprox(float3(0.04, 0.04, 0.04), roughness, 0.5);
    OutNormals[id.xy] = float4(normal, roughness);
    OutDiffuse[id.xy] = float4(diffuse, 1.0);
    OutSpecular[id.xy] = float4(specular, 1.0);
}
