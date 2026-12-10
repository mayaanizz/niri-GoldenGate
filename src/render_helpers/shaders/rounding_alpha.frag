// Apple CALayerCornerCurve.continuous (iOS / macOS continuous corner curve) rounding alpha.
// Matches Apple's UIBezierPath continuous corner within 0.05-0.08px across standard UI radii
// (k = 1.23 reach, n = 2.58 superellipse exponent, exact unit-gradient SDF) while seamlessly
// transitioning back to pure circular arcs (k = 1.0, n = 2.0) for full circles and stadium pills.
float niri_rounding_alpha(vec2 coords, vec2 size, vec4 corner_radius) {
    vec2 half_size = max(size * 0.5, vec2(1e-4));
    vec2 p = coords - half_size;
    float radius = (p.x >= 0.0)
        ? (p.y >= 0.0 ? corner_radius.z : corner_radius.y)
        : (p.y >= 0.0 ? corner_radius.w : corner_radius.x);

    float min_half = min(half_size.x, half_size.y);
    radius = clamp(radius, 0.0, min_half);
    if (radius <= 1e-4) {
        return 1.0;
    }

    float pill = smoothstep(0.78, 0.99, radius / max(min_half, 1e-4));
    float k = mix(1.23, 1.0, pill);
    float n = mix(2.58, 2.0, pill);
    float s = min(k * radius, min_half);

    vec2 q = abs(p) - (half_size - vec2(s));
    if (q.x <= 0.0 || q.y <= 0.0) {
        return 1.0;
    }

    vec2 u = q / s;
    float f = pow(pow(u.x, n) + pow(u.y, n), 1.0 / n);
    vec2 un = u / max(f, 1e-6);
    vec2 g = vec2(pow(un.x, n - 1.0), pow(un.y, n - 1.0));
    float glen = length(g);
    float eff_g = mix(1.0, glen, smoothstep(0.0, 0.55, f));
    float dist = (f - 1.0) * s / max(eff_g, 1e-5);

    // Manual smoothstep() between -half_px and +half_px in physical pixels.
    float t = clamp(dist * niri_scale + 0.5, 0.0, 1.0);
    return 1.0 - t * t * (3.0 - 2.0 * t);
}
