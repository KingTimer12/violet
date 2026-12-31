// The light along the bottom of the title bar: the open connection's colour,
// and pulses across the spectrum while a query runs.
//
// param(0) = the connection's colour; alpha is how strong it glows
// param(1) = the line where no light falls
// param(2) = (where the glow is, how wide, mode, 0), lengths in points
//            mode 0: at rest, 1: a query runs, 2: lit from end to end

fn light_spectrum(t: f32) -> vec3<f32> {
    let rose = vec3<f32>(0.984, 0.443, 0.522);
    let amber = vec3<f32>(0.984, 0.749, 0.141);
    let green = vec3<f32>(0.204, 0.827, 0.600);
    let sky = vec3<f32>(0.220, 0.741, 0.973);
    let violet = vec3<f32>(0.545, 0.361, 0.965);
    let s = clamp(t, 0.0, 1.0) * 4.0;
    var c = mix(rose, amber, clamp(s, 0.0, 1.0));
    c = mix(c, green, clamp(s - 1.0, 0.0, 1.0));
    c = mix(c, sky, clamp(s - 2.0, 0.0, 1.0));
    return mix(c, violet, clamp(s - 3.0, 0.0, 1.0));
}

fn shade(p: ShadeInput) -> vec4<f32> {
    let tint = param(0u);
    let rest = param(1u);
    let at = param(2u);
    let x = p.px.x / p.scale;
    let up = (p.size.y - p.px.y) / p.scale;

    if (at.z > 1.5) {
        let line = clamp(2.0 - up, 0.0, 1.0);
        let halo = exp(-up / 6.0) * 0.30;
        return vec4<f32>(tint.rgb, max(line, halo));
    }

    let off = (x - at.x) / max(at.y, 1.0);
    let near = exp(-off * off);
    let glow = tint.a * near * exp(-up / 16.0);
    let line = clamp(1.0 - up + 0.5, 0.0, 1.0);
    // The glow, with the line over it.
    var rgb = mix(tint.rgb, mix(rest.rgb, tint.rgb, near * 0.75), line);
    var a = max(glow, line);

    if (at.z > 0.5) {
        var lit = 0.0;
        for (var i = 0u; i < 3u; i += 1u) {
            let head = fract(p.time * 0.42 + f32(i) / 3.0) * 1.5 - 0.1;
            let behind = head - p.uv.x;
            // A short nose, a long tail.
            lit += select(exp(behind * 90.0), exp(-behind * 7.0), behind > 0.0);
        }
        lit = min(lit, 1.0);
        let thread = clamp(2.0 - up, 0.0, 1.0) * lit;
        let halo = exp(-up / 6.0) * 0.38 * lit;
        let pulse = max(thread, halo);
        rgb = mix(rgb, light_spectrum(p.uv.x), pulse / max(max(pulse, a), 1e-4));
        a = max(a, pulse);
    }
    return vec4<f32>(rgb, a);
}
