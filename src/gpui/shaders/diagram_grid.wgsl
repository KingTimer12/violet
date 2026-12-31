// The dots behind a diagram. They move with it, and fade as they get close.
//
// param(0) = colour
// param(1) = (pan x, pan y, distance between dots, radius), logical pixels

fn shade(p: ShadeInput) -> vec4<f32> {
    let color = param(0u);
    let dots = param(1u) * p.scale;
    let cell = (fract((p.px - dots.xy) / dots.z + 0.5) - 0.5) * dots.z;
    let on = clamp(dots.w + 0.5 - length(cell), 0.0, 1.0);
    return vec4<f32>(color.rgb, color.a * on);
}
