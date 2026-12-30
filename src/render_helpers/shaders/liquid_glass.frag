// niri-GoldenGate compositor shader: a 1:1 attempt at iOS 27 Liquid Glass.
precision highp float;

varying vec2 niri_v_coords;

uniform float niri_scale;
uniform float niri_alpha;

#if defined(DEBUG_FLAGS)
uniform float niri_tint;
#endif

uniform sampler2D tex_sharp;
uniform sampler2D tex_fog;
uniform sampler2D tex_frost;
uniform sampler2D tex_env;

uniform mat3 input_to_geo;
uniform mat3 input_to_tex;
uniform vec2 geo_size;
uniform vec2 crop_size;
uniform vec4 corner_radius;
uniform vec4 bg_color;

uniform float has_blur;
uniform float glass_tint;
uniform float glass_refraction;
uniform float glass_rims;
uniform float glass_dark_mode;
uniform float progressive_blur;
uniform float progressive_dir;
uniform float progressive_strength;
uniform float blur_fade;
uniform float noise;
uniform float saturation;

// Exact 4-corner Apple continuous corner curve (CALayerCornerCurve.continuous) SDF.
// corner_radius = (top_left, top_right, bottom_right, bottom_left) matching niri CornerRadius.
float sdRoundedBox4(vec2 p, vec2 b, vec4 cr) {
    vec2 rSide = (p.x > 0.0) ? vec2(cr.z, cr.y) : vec2(cr.w, cr.x);
    float r = (p.y > 0.0) ? rSide.x : rSide.y;
    float minHalf = min(b.x, b.y);
    r = clamp(r, 0.0, minHalf);
    if (r <= 1e-4) {
        vec2 q = abs(p) - b;
        return min(max(q.x, q.y), 0.0) + length(max(q, vec2(0.0)));
    }
    float pill = smoothstep(0.78, 0.99, r / max(minHalf, 1e-4));
    float k = mix(1.23, 1.0, pill);
    float n = mix(2.58, 2.0, pill);
    float s = min(k * r, minHalf);
    vec2 q = abs(p) - (b - vec2(s));
    if (q.x > 0.0 && q.y > 0.0) {
        vec2 u = q / s;
        float f = pow(pow(u.x, n) + pow(u.y, n), 1.0 / n);
        vec2 un = u / max(f, 1e-6);
        vec2 g = vec2(pow(un.x, n - 1.0), pow(un.y, n - 1.0));
        float glen = length(g);
        float effG = mix(1.0, glen, smoothstep(0.0, 0.55, f));
        return (f - 1.0) * s / max(effG, 1e-5);
    }
    return max(q.x, q.y) - s;
}

vec2 calcNormal4(vec2 p, vec2 b, vec4 cr) {
    const float e = 0.5;
    vec2 g = vec2(
        sdRoundedBox4(p + vec2(e, 0.0), b, cr) - sdRoundedBox4(p - vec2(e, 0.0), b, cr),
        sdRoundedBox4(p + vec2(0.0, e), b, cr) - sdRoundedBox4(p - vec2(0.0, e), b, cr)
    );
    float l = length(g);
    return l > 1e-4 ? (g / l) : vec2(0.0, -1.0);
}

vec3 compositeBg(vec4 c) {
    return c.rgb + bg_color.rgb * (1.0 - c.a);
}

vec3 sampleDisp(sampler2D tex, vec2 baseUv, vec2 dispUv) {
    vec2 rUv = clamp(baseUv - dispUv, vec2(0.001), vec2(0.999));
    vec2 gUv = clamp(baseUv,          vec2(0.001), vec2(0.999));
    vec2 bUv = clamp(baseUv + dispUv, vec2(0.001), vec2(0.999));
    return vec3(
        compositeBg(texture2D(tex, rUv)).r,
        compositeBg(texture2D(tex, gUv)).g,
        compositeBg(texture2D(tex, bUv)).b
    );
}

vec3 adjustSaturation(vec3 c, float sat) {
    float luma = dot(c, vec3(0.2126, 0.7152, 0.0722));
    return mix(vec3(luma), c, sat);
}

vec3 blendOverlay(vec3 base, vec3 blend) {
    vec3 lo = 2.0 * base * blend;
    vec3 hi = 1.0 - 2.0 * (1.0 - base) * (1.0 - blend);
    return mix(lo, hi, step(vec3(0.5), base));
}

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// GLSL ES 1.00 safe helpers (strict ES2 forbids edge0 >= edge1 in smoothstep and x <= 0 in pow)
float revSmooth(float hi, float lo, float x) {
    return 1.0 - smoothstep(lo, hi, x);
}

float safePow(float x, float y) {
    return x <= 0.0 ? 0.0 : pow(x, y);
}

void main() {
    vec2 geoUv = (input_to_geo * vec3(niri_v_coords, 1.0)).xy;
    if (geoUv.x < 0.0 || geoUv.x > 1.0 || geoUv.y < 0.0 || geoUv.y > 1.0) {
        gl_FragColor = vec4(0.0);
        return;
    }

    vec2 halfPill = max(geo_size * 0.5, vec2(1.0));
    float minHalf = min(halfPill.x, halfPill.y);
    vec2 p = geoUv * geo_size - halfPill;

    float d = sdRoundedBox4(p, halfPill, corner_radius);
    float edgeT = clamp(d * niri_scale + 0.5, 0.0, 1.0);
    float insideMask = 1.0 - edgeT * edgeT * (3.0 - 2.0 * edgeT);
    if (insideMask <= 0.001) {
        gl_FragColor = vec4(0.0);
        return;
    }

    float edgeDist = max(-d, 0.0);

    // -------------------------------------------------------------------------
    // 1. Progressive Blur Gradient & Fade-In Blur Phase
    // -------------------------------------------------------------------------
    float fadeFactor = clamp(blur_fade, 0.0, 1.0);
    if (fadeFactor <= 0.001) {
        gl_FragColor = vec4(0.0);
        return;
    }

    float progFactor = 1.0;
    if (progressive_blur > 0.5) {
        float rawProg = 1.0 - geoUv.y; // 0: top
        if (progressive_dir > 3.5) {
            rawProg = abs(geoUv.y * 2.0 - 1.0); // 4: edges
        } else if (progressive_dir > 2.5) {
            rawProg = geoUv.x; // 3: right
        } else if (progressive_dir > 1.5) {
            rawProg = 1.0 - geoUv.x; // 2: left
        } else if (progressive_dir > 0.5) {
            rawProg = geoUv.y; // 1: bottom
        }
        float span = clamp(progressive_strength, 0.15, 1.0);
        float normProg = clamp((rawProg - (1.0 - span)) / span, 0.0, 1.0);
        progFactor = smoothstep(0.0, 1.0, normProg);
        progFactor = safePow(progFactor, 1.12);
    }

    // Combined spatial & temporal optical strength (0 = clear sharp glass, 1 = full target glass)
    float opticalPhase = progFactor * fadeFactor;

    // -------------------------------------------------------------------------
    // 2. Blur & Edge Refraction
    // -------------------------------------------------------------------------
    float baseTint = clamp(glass_tint, 0.0, 1.0);
    float targetFogT = clamp(baseTint / 0.58, 0.0, 1.0);
    float targetFrostT = smoothstep(0.52, 0.90, baseTint);

    float t = baseTint * opticalPhase;
    float fogStageT = clamp(t / 0.58, 0.0, 1.0);
    float frostStageT = smoothstep(0.52, 0.90, t);

    // Monotonic, gradual lens refraction build across the full 0 -> 1 fade-in
    // (anchored to targetFrostT so refraction never spikes early and shrinks back)
    float refrFade = safePow(fadeFactor, 2.15);
    float refrScale = max(glass_refraction, 0.0)
        * mix(0.22, 1.0, progFactor)
        * refrFade;

    // Physical material depth (0.0 = thin pill/bar -> 1.0 = deep glass card/window):
    // Derived from surface cross-section (minHalf) and corner curvature (gated by size so
    // slim full-radius pills stay delicate while deep rounded folders/modals thicken gently).
    float sizeDepth = smoothstep(18.0, 145.0, minHalf);
    float maxRadius = min(max(max(corner_radius.x, corner_radius.y), max(corner_radius.z, corner_radius.w)), minHalf);
    float radiusDepth = smoothstep(12.0, 28.0, maxRadius) * smoothstep(18.0, 48.0, minHalf);
    float materialDepth = clamp(sizeDepth * 0.84 + radiusDepth * 0.16, 0.0, 1.0);

    float baseBevel = mix(13.5, 9.5, targetFrostT);
    float targetBevelW = min(baseBevel, minHalf * 0.56);
    float bevelW = max(targetBevelW * mix(0.35, 1.0, refrFade), 1.0);
    float dispersedSpan = clamp(minHalf * mix(0.28, 0.36, materialDepth), 10.0, 20.0);

    bool inBevel = (edgeDist < bevelW) && (refrScale > 0.001);
    bool inRimZone = (glass_rims > 0.5) && (edgeDist < dispersedSpan);

    // Only compute the 4-tap SDF normal on the outer bevel/rim pixels (~8-12% of area).
    vec2 n2 = (inBevel || inRimZone) ? calcNormal4(p, halfPill, corner_radius) : vec2(0.0, -1.0);

    vec2 texCenter = (input_to_tex * vec3(niri_v_coords, 1.0)).xy;
    vec2 refractUv = texCenter;
    vec2 dispUv = vec2(0.0);
    float edgeFold = 0.0;
    float dispPx = 0.0;

    if (inBevel) {
        float uBevel = 1.0 - clamp(edgeDist / bevelW, 0.0, 1.0);
        float domeSlope = uBevel * uBevel * (2.35 - 1.35 * uBevel);
        edgeFold = safePow(uBevel, 4.2);

        float lensFog = mix(15.5, 11.5, targetFogT);
        float lensPx = mix(lensFog, 3.6, targetFrostT)
            * clamp(minHalf / 26.0, 0.45, 1.20)
            * refrScale;
        dispPx = mix(mix(1.45, 0.80, targetFogT), 0.18, targetFrostT)
            * (domeSlope * 0.62 + edgeFold * 0.52)
            * refrScale;

        // Convex refraction pulls inward along -n2 (always inside captured framebuffer!)
        vec2 invCrop = 1.0 / max(crop_size, vec2(1.0));
        vec2 refractOffsetPx = -n2 * (domeSlope * lensPx + edgeFold * lensPx * 0.45);
        refractUv = (input_to_tex * vec3(niri_v_coords + refractOffsetPx * invCrop, 1.0)).xy;
        dispUv = (input_to_tex * vec3(niri_v_coords + (n2 * dispPx) * invCrop, 1.0)).xy - texCenter;
    }

    vec2 clampedUv = clamp(refractUv, vec2(0.001), vec2(0.999));

    float bevelSharpness = smoothstep(0.0, max(bevelW * 0.92, 0.01), edgeDist);
    float fogBlurMix = mix(0.04, 0.54, safePow(fogStageT, 0.92)) * mix(0.32, 1.0, bevelSharpness);
    float blurMix = mix(fogBlurMix, 1.0, frostStageT) * smoothstep(0.0, 0.85, opticalPhase);

    bool needSharp = (has_blur <= 0.5) || (blurMix < 0.99) || (progressive_blur > 0.5);
    vec3 clearRefract = vec3(0.0);
    if (needSharp) {
        if (inBevel && dispPx > 0.12) {
            clearRefract = sampleDisp(tex_sharp, refractUv, dispUv);
        } else {
            clearRefract = compositeBg(texture2D(tex_sharp, clampedUv));
        }
    }

    vec3 transmitted = clearRefract;
    vec3 localBlurred = clearRefract;
    vec3 envColor = clearRefract;

    if (has_blur > 0.5) {
        bool needFog = (frostStageT < 0.998) || (progressive_blur > 0.5);
        bool needFrost = (frostStageT > 0.002) || (progressive_blur > 0.5);
        vec3 kawaseFog = needFog ? compositeBg(texture2D(tex_fog, clampedUv)) : vec3(0.0);
        vec3 kawaseFrost = needFrost ? compositeBg(texture2D(tex_frost, clampedUv)) : kawaseFog;
        if (!needFog) {
            kawaseFog = kawaseFrost;
        }
        envColor = compositeBg(texture2D(tex_env, clamp(texCenter, vec2(0.01), vec2(0.99))));

        localBlurred = mix(kawaseFog, kawaseFrost, frostStageT);

        if (progressive_blur > 0.5) {
            // True variable-radius optical blur progression (not a sharp+fog masked crossfade):
            // grow a 2D Vogel-disk Gaussian kernel continuously from 0px -> ~7.5px on tex_sharp,
            // then variance-match smoothly into Kawase tex_fog (~11px) and tex_frost (~26px).
            float progCurve = safePow(opticalPhase, 1.75);
            float maxProgSigma = mix(10.0, 28.0, baseTint);
            float sigma = maxProgSigma * progCurve;

            vec3 progCol = clearRefract;
            if (sigma >= 0.12) {
                if (sigma < 12.5) {
                    float gatherSigma = min(sigma, 7.5);
                    float diskR = gatherSigma * 2.15;
                    vec2 invCropPx = 1.0 / max(crop_size, vec2(1.0));
                    vec3 diskAcc = clearRefract;
                    float wSum = 1.0;
                    for (int k = 1; k <= 16; ++k) {
                        float fk = float(k);
                        float frac = (fk + 0.5) / 17.0;
                        float rNorm = sqrt(frac);
                        float ang = fk * 2.39996323;
                        vec2 offGeo = vec2(cos(ang), sin(ang)) * (rNorm * diskR) * invCropPx;
                        vec2 offTex = (input_to_tex * vec3(niri_v_coords + offGeo, 1.0)).xy - texCenter;
                        vec2 tapUv = clamp(refractUv + offTex, vec2(0.001), vec2(0.999));
                        float w = exp(-2.3 * frac);
                        diskAcc += compositeBg(texture2D(tex_sharp, tapUv)) * w;
                        wSum += w;
                    }
                    progCol = diskAcc / wSum;
                    if (sigma > 5.0) {
                        progCol = mix(progCol, kawaseFog, smoothstep(5.0, 12.5, sigma));
                    }
                } else {
                    progCol = kawaseFog;
                }
                if (sigma > 12.5) {
                    progCol = mix(progCol, kawaseFrost, smoothstep(12.5, 26.0, sigma) * mix(0.45, 1.0, baseTint));
                }
            }
            transmitted = progCol;
        } else {
            transmitted = needSharp ? mix(clearRefract, localBlurred, blurMix) : localBlurred;
        }
    }

    // Optical saturation lift (respects Niri's configured saturation gently)
    float baseSat = mix(1.0, mix(mix(1.14, 1.24, fogStageT), 1.34, frostStageT), opticalPhase);
    float effSat = baseSat * mix(1.0, clamp(saturation, 0.0, 2.5), 0.35 * opticalPhase);
    transmitted = adjustSaturation(transmitted, effSat);

    // Subtle specular caustic along curved inner rim
    if (edgeFold > 0.001) {
        float luma = dot(transmitted, vec3(0.2126, 0.7152, 0.0722));
        float caustic = edgeFold * mix(0.13, 0.02, targetFrostT) * mix(1.0, 0.48, targetFogT) * (0.4 + 0.6 * luma) * min(refrScale, 1.35);
        transmitted = clamp(transmitted + vec3(caustic), vec3(0.0), vec3(1.0));
    }

    // -------------------------------------------------------------------------
    // 3. Adaptive Glass Tint
    // -------------------------------------------------------------------------
    vec3 lightVeilCol = vec3(0.972, 0.978, 0.990);
    vec3 darkVeilCol  = vec3(0.205, 0.212, 0.232);
    vec3 baseVeilColor = mix(lightVeilCol, darkVeilCol, glass_dark_mode);

    vec3 envBlend = mix(envColor, localBlurred, 0.50);
    vec3 envChroma = adjustSaturation(envBlend, 1.40);
    float envLuma = max(dot(envChroma, vec3(0.2126, 0.7152, 0.0722)), 0.03);
    float targetVeilLuma = mix(0.90, 0.25, glass_dark_mode);
    vec3 normalizedEnvTint = clamp(envChroma * clamp(targetVeilLuma / envLuma, 0.45, 2.2), vec3(0.0), vec3(1.0));
    vec3 adaptedVeilColor = mix(baseVeilColor, normalizedEnvTint, mix(0.28, 0.50, glass_dark_mode));

    float veilAlphaLight = mix(0.02, 0.56, safePow(baseTint, 0.80));
    float veilAlphaDark  = mix(0.05, 0.60, safePow(baseTint, 0.78));
    float veilAlpha = mix(veilAlphaLight, veilAlphaDark, glass_dark_mode) * opticalPhase;
    float bevelRelief = mix(mix(0.84, 1.0, smoothstep(0.0, max(bevelW * 0.75, 0.01), edgeDist)), 1.0, frostStageT);
    float effectiveVeil = clamp(veilAlpha * bevelRelief, 0.0, 0.62);

    vec3 glassRgb = mix(transmitted, adaptedVeilColor, effectiveVeil);

    // -------------------------------------------------------------------------
    // 4. Depth-Coupled Glass Edge Highlights
    // -------------------------------------------------------------------------
    if (inRimZone) {
        float rimFade = smoothstep(0.14, 0.92, fadeFactor) * mix(0.18, 1.0, smoothstep(0.04, 0.62, progFactor));
        vec2 normP = p / max(halfPill, vec2(1.0));
        float radLen = length(normP);
        vec2 radDir = radLen > 1e-4 ? (normP / radLen) : n2;
        vec2 rawLightDir = mix(n2, radDir, 0.70);
        float lightLen = length(rawLightDir);
        vec2 lightDir = lightLen > 1e-4 ? (rawLightDir / lightLen) : n2;

        float vertW = safePow(abs(lightDir.y), mix(2.45, 2.05, materialDepth));
        float topMask = smoothstep(-0.05, 0.45, -lightDir.y);
        float bottomMask = smoothstep(-0.05, 0.45, lightDir.y);
        float horizW = safePow(abs(n2.x), 1.85);

        float crispSideDarkLine = revSmooth(1.10, 0.16, edgeDist) * horizW;
        float sideHairline = revSmooth(0.75, 0.0, edgeDist) * mix(0.04, 0.22, horizW);
        float totalDarkRim = clamp(crispSideDarkLine * 0.42 + sideHairline, 0.0, 0.48)
            * mix(0.92, 0.70, t * 0.45) * rimFade;

        vec3 lateralOverlay = blendOverlay(glassRgb, vec3(0.0));
        float whiteFloor = smoothstep(0.86, 1.0, min(glassRgb.r, min(glassRgb.g, glassRgb.b)));
        vec3 lateralTarget = mix(lateralOverlay, glassRgb * 0.74, whiteFloor * 0.55);
        lateralTarget = mix(lateralTarget, glassRgb * 0.58, glass_dark_mode * 0.58);
        glassRgb = mix(glassRgb, lateralTarget, totalDarkRim);

        float topDownDir = topMask * 1.0 + bottomMask * 0.85;
        vec3 topKeyCol = vec3(1.0, 1.0, 1.0);
        vec3 botKeyCol = mix(vec3(0.99, 0.995, 1.0), vec3(0.94, 0.97, 1.0), glass_dark_mode);
        vec3 keyCol = mix(botKeyCol, topKeyCol, topMask);

        // Layer 2: Subtle, tight inward top/down atmospheric glass sheen
        float dispersedT = 1.0 - clamp(edgeDist / dispersedSpan, 0.0, 1.0);
        float dispersedCurve = safePow(dispersedT, mix(2.95, 2.60, materialDepth));
        float dispersedVertW = safePow(abs(lightDir.y), mix(1.75, 1.55, materialDepth)) * topDownDir;
        float dispersedKeyAmount = clamp(
            dispersedCurve * dispersedVertW * mix(0.14, 0.09, t)
                * (1.0 + 0.22 * materialDepth) * rimFade,
            0.0, 0.22
        );

        // Layer 1: Material-depth-coupled top/down bent-glass specular key light.
        // Anchored close to the outer rim with a compact softly-blurred Gaussian crest
        // plus a low-amplitude exponential optical-bend shoulder right behind it so
        // slim pills stay delicate while deeper rounded glass bends light slightly more
        // luminously and softly without forming a broad band or flat-top white stripe.
        float depthCurve = safePow(materialDepth, 0.82);
        float peakDist = mix(0.24, 0.48, materialDepth);
        float outerSoft = mix(0.20, 0.40, materialDepth);
        float innerSigma = mix(0.40, 0.80, materialDepth);
        float outerSigma = mix(0.28, 0.46, materialDepth);
        float distFromPeak = edgeDist - peakDist;
        float bendSigma = distFromPeak >= 0.0 ? innerSigma : outerSigma;
        float bendGauss = exp(-0.5 * (distFromPeak * distFromPeak) / max(bendSigma * bendSigma, 0.04));

        float rimEnvelope = smoothstep(-0.14, outerSoft, edgeDist);
        float sharpKeyRim = bendGauss * rimEnvelope;

        // Smooth exponential optical-bend shoulder immediately behind the crest
        float tailDecay = mix(1.75, 4.20, materialDepth);
        float bendTail = exp(-max(edgeDist - peakDist, 0.0) / tailDecay) * rimEnvelope * vertW;

        float topDownProfile = vertW * topDownDir;
        float depthIntensity = mix(1.0, 1.30, depthCurve);
        float keyStrength = mix(0.76, 0.58, t) * depthIntensity * rimFade;

        // Soft-knee tone map prevents flat-top 1.0 clipping while preserving a sleek luminous crest
        float rawKeyEnergy = sharpKeyRim * 0.82 * topDownProfile * keyStrength;
        float keyLine = clamp(1.0 - exp(-rawKeyEnergy * 1.12), 0.0, 0.88);

        float tailWeight = mix(0.14, 0.28, materialDepth);
        float keyCatch = clamp(bendTail * topDownDir * tailWeight * mix(1.0, 0.68, t) * depthIntensity * rimFade, 0.0, 0.36);
        float keyOverlayAmount = clamp(1.0 - (1.0 - keyLine) * (1.0 - keyCatch), 0.0, 0.92);

        vec3 dispersedLit = mix(glassRgb, blendOverlay(glassRgb, keyCol), dispersedKeyAmount);
        vec3 over1 = blendOverlay(dispersedLit, keyCol);
        vec3 over2 = blendOverlay(over1, keyCol);
        glassRgb = mix(dispersedLit, over1, keyOverlayAmount);

        // 2nd overlay pass concentrates luminosity on the tight blurred crest and immediately adjacent bend
        float secondPassRaw = (sharpKeyRim * mix(0.46, 0.40, materialDepth) + bendTail * mix(0.04, 0.14, materialDepth)) * topDownProfile * keyStrength;
        glassRgb = mix(glassRgb, over2, clamp(1.0 - exp(-secondPassRaw * 0.95), 0.0, 0.50));
    }

    if (noise > 0.0) {
        glassRgb += (hash12(gl_FragCoord.xy) - 0.5) * noise * opticalPhase;
    }

    glassRgb = clamp(glassRgb, vec3(0.0), vec3(1.0));
    float fadePresence = smoothstep(0.0, 0.55, fadeFactor);
    float progPresence = (progressive_blur > 0.5) ? smoothstep(0.0, 0.18, progFactor) : 1.0;
    float finalAlpha = insideMask * niri_alpha * fadePresence * progPresence;
    vec4 color = vec4(glassRgb * finalAlpha, finalAlpha);

#if defined(DEBUG_FLAGS)
    if (niri_tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}
