// The welcome page: strands of every colour run into the logo, and one
// violet light leaves it.
//
// param(0) = (the logo's x from 0 to 1, its y in points, how far the light
//             got from 0 to 1, how strong it is)
// param(1) = (the mouse, in points, 0, 0); far outside when it is not there
// param(2) = violet

const PRISM_STRANDS: i32 = 7;

fn prism_spectrum(t: f32) -> vec3<f32> {
    let rose = vec3<f32>(0.957, 0.247, 0.369);
    let amber = vec3<f32>(0.961, 0.620, 0.043);
    let green = vec3<f32>(0.063, 0.725, 0.506);
    let sky = vec3<f32>(0.055, 0.647, 0.914);
    let violet = vec3<f32>(0.545, 0.361, 0.965);
    let s = clamp(t, 0.0, 1.0) * 4.0;
    var c = mix(rose, amber, clamp(s, 0.0, 1.0));
    c = mix(c, green, clamp(s - 1.0, 0.0, 1.0));
    c = mix(c, sky, clamp(s - 2.0, 0.0, 1.0));
    return mix(c, violet, clamp(s - 3.0, 0.0, 1.0));
}

// Where strand `i` is at `t`: 0 at the logo, 1 at the window's edge.
fn prism_strand(i: i32, t: f32, height: f32) -> f32 {
    let lane = (f32(i) - 3.0) / 3.0;
    let away = t * t * (3.0 - 2.0 * t);
    let sway = sin(t * 5.2 + f32(i) * 1.9) * 9.0;
    return (lane * height * 0.52 + sway) * away;
}

fn shade(p: ShadeInput) -> vec4<f32> {
    let at = param(0u);
    let mouse = param(1u).xy;
    let violet = param(2u).rgb;
    let px = p.px / p.scale;
    let size = p.size / p.scale;
    let logo = vec2<f32>(at.x * size.x, at.y);
    let lamp = px - mouse;
    let lit = 1.0 + 1.6 * exp(-dot(lamp, lamp) / 22000.0);
    var sum = vec4<f32>(0.0);

    if (px.x < logo.x) {
        let along = px.x / logo.x;
        let t = 1.0 - along;
        // Out of the dark at the edge, drawn towards the logo.
        let shown = smoothstep(0.02, 0.45, along) * smoothstep(0.0, 0.10, at.z * 1.45 - along);
        let ahead = 1.0 / logo.x;
        for (var i = 0; i < PRISM_STRANDS; i += 1) {
            let y = prism_strand(i, t, size.y);
            let slope = prism_strand(i, t - ahead, size.y) - y;
            let d = abs(px.y - logo.y - y) / sqrt(1.0 + slope * slope);
            let core = clamp(1.15 - d, 0.0, 1.0) * 0.85;
            let halo = exp(-d / 7.0) * 0.16;
            let a = (core + halo) * shown;
            sum += vec4<f32>(prism_spectrum(f32(i) / 6.0) * a, a);
        }
    } else {
        let u = (px.x - logo.x) / max(size.x - logo.x, 1.0);
        let shown = smoothstep(0.0, 0.12, (at.z - 0.62) * 2.95 - u) * pow(1.0 - u, 1.4);
        let d = abs(px.y - logo.y);
        let core = clamp(1.7 - d, 0.0, 1.0);
        let halo = exp(-d / (9.0 + 26.0 * u)) * 0.34;
        let a = (core + halo) * shown;
        sum += vec4<f32>(violet * a, a);
    }
    let near = length(px - logo);
    let bloom = exp(-near / 62.0) * 0.42 * smoothstep(0.45, 1.0, at.z);
    sum += vec4<f32>(violet * bloom, bloom);

    // Nothing is cut off at the top or the bottom.
    let edge = smoothstep(0.0, 26.0, px.y) * smoothstep(0.0, 26.0, size.y - px.y);
    let a = min(sum.a * lit * at.w * edge, 1.0);
    return vec4<f32>(sum.rgb / max(sum.a, 1e-4), a);
}
