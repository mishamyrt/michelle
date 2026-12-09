#include <metal_stdlib>

using namespace metal;

vertex float4 theme_transition_vertex(uint vertex_id [[vertex_id]]) {
    float2 position = float2((vertex_id << 1) & 2, vertex_id & 2);
    return float4(position * 2.0 - 1.0, 0.0, 1.0);
}

uint theme_particle_hash(uint2 cell) {
    uint noise = cell.x * 1597334677u ^ cell.y * 3812015801u;
    noise = (noise ^ (noise >> 16)) * 0x7feb352du;
    noise = (noise ^ (noise >> 15)) * 0x846ca68bu;
    return noise ^ (noise >> 16);
}

struct ThemeWind {
    float2 size;
    float progress;
    uint seed;
    uint reverse;
};

float2 theme_wind_position(float2 position, constant ThemeWind &wind) {
    if (wind.reverse) position.x = wind.size.x - position.x;
    return position;
}

// Keep the main sweep at its original speed and leave the last part for fine ash.
constant float theme_main_speed = 650.0 / 550.0;

float theme_wind_front(float2 uv, uint seed) {
    float phase = float(seed & 255u) * 0.025;
    float gust = sin(uv.y * 11.0 + phase) + 0.45 * sin(uv.y * 27.0 - uv.x * 9.0 + phase);
    return 0.68 * uv.x + 0.042 * gust + 0.052;
}

fragment float4 theme_transition_fragment(
    float4 position [[position]],
    texture2d<float, access::read> old_frame [[texture(0)]],
    constant ThemeWind &wind [[buffer(0)]]) {
    uint2 pixel = uint2(position.xy);
    if (wind.progress >= 1.0) return float4(0.0);
    if (wind.progress <= 0.0) return old_frame.read(pixel);

    float2 sweep_position = theme_wind_position(position.xy, wind);
    float2 uv = sweep_position / wind.size;
    float2 warped = sweep_position + 2.5 * sin(sweep_position.yx * float2(0.13, 0.19));
    uint2 cell = uint2(max(warped, 0.0) / 4.0);
    float grain = float(theme_particle_hash(cell ^ wind.seed) & 255u) / 255.0;
    float release = theme_wind_front(uv, wind.seed) + 0.19 * grain;
    if (wind.progress * theme_main_speed < release) return old_frame.read(pixel);
    return float4(0.0);
}

struct ThemeAsh {
    float4 position [[position]];
    uint2 origin [[flat]];
    float opacity [[flat]];
};

vertex ThemeAsh theme_ash_vertex(uint vertex_id [[vertex_id]], uint instance [[instance_id]],
                                 constant ThemeWind &wind [[buffer(0)]]) {
    constexpr float spacing = 12.0;
    uint columns = uint(ceil(wind.size.x / spacing));
    uint2 cell = uint2(instance % columns, instance / columns);
    uint noise = theme_particle_hash(cell ^ wind.seed);
    ThemeAsh ash = {float4(2.0, 2.0, 0.0, 1.0), uint2(0), 0.0};
    bool fine = (noise & 7u) < 3u;

    float2 jitter = float2((noise >> 3) & 31u, (noise >> 8) & 31u) / 32.0;
    float2 origin = (float2(cell) + jitter) * spacing;
    if (any(origin >= wind.size)) return ash;
    float2 uv = origin / wind.size;
    float random = float((noise >> 13) & 255u) / 255.0;
    float time = wind.progress * theme_main_speed;
    float delay = fine ? mix(0.23, 0.36, random) : mix(0.09, 0.18, random);
    float age = time - theme_wind_front(uv, wind.seed) - delay;
    float lifetime = fine ? mix(0.17, 0.31, random) : mix(0.075, 0.28, random * random);
    if (age <= (fine ? -0.15 : 0.0) || age >= lifetime) return ash;

    // Nearby flakes catch the same gust, with independent lift and drag.
    float phase = dot(uv, float2(13.0, 18.0)) + float(wind.seed & 255u) * 0.025;
    float drag = float((noise >> 21) & 31u) / 31.0;
    float lift = float((noise >> 26) & 63u) / 63.0 - 0.5;
    float flight = max(age, 0.0);
    float2 gust = sin(phase + flight * float2(20.0, 15.0) + float2(0.0, 1.6))
                - sin(phase + float2(0.0, 1.6));
    float2 drift = flight * float2(mix(0.21, 0.50, drag), -0.07 + 0.29 * lift)
                 + gust * float2(0.023, 0.036);
    if (fine) drift *= smoothstep(0.0, 0.13, flight);
    float2 corner = float2(vertex_id & 1u, vertex_id >> 1u) * 2.0 - 1.0;
    float angle = lift * 2.0 + flight * (drag - 0.5) * 20.0;
    corner = float2(corner.x * cos(angle) - corner.y * sin(angle),
                    corner.x * sin(angle) + corner.y * cos(angle));
    float radius = fine ? mix(0.65, 1.4, drag) : mix(1.0, 2.7, drag);
    float2 position = origin + wind.size * drift + corner * radius;
    position = theme_wind_position(position, wind);
    ash.position = float4(position / wind.size * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    ash.origin = uint2(origin);
    if (wind.reverse) ash.origin.x = uint(wind.size.x) - 1u - ash.origin.x;
    float appear = fine ? smoothstep(-0.15, -0.09, age) : smoothstep(0.0, 0.016, age);
    ash.opacity = appear * (1.0 - smoothstep(lifetime * 0.56, lifetime, age));
    ash.opacity *= 1.0 - (fine ? smoothstep(0.97, 1.0, wind.progress) : smoothstep(0.94, 1.0, time));
    return ash;
}

fragment float4 theme_ash_fragment(ThemeAsh ash [[stage_in]],
                                   texture2d<float, access::read> old_frame [[texture(0)]]) {
    return old_frame.read(ash.origin) * ash.opacity;
}
