// A foreign key of a diagram: straight runs with round corners between
// them, and the marks of its two ends.
//
// Lengths are in the diagram's own units: the element's width in them says
// how large one is on the screen, zoom and display scale included.
//
// param(0)    = colour
// param(1)    = (how many points, corner radius, thickness, element's width)
// param(2)    = (many rows point, may point at none, thinnest line in pixels,
//                light runs along it)
// param(3..5) = the points, two in each: at most six

fn link_point(i: u32) -> vec2<f32> {
    let pair = param(3u + i / 2u);
    return select(pair.zw, pair.xy, i % 2u == 0u);
}

fn link_segment(q: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let along = b - a;
    let t = clamp(dot(q - a, along) / max(dot(along, along), 1e-6), 0.0, 1.0);
    return length(q - a - along * t);
}

fn link_way(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return (b - a) / max(length(b - a), 1e-6);
}

fn link_path(q: vec2<f32>, count: u32, corner: f32) -> f32 {
    var d = 1e9;
    var from_ = link_point(0u);
    for (var i = 1u; i < count; i += 1u) {
        let at = link_point(i);
        var end = at;
        var next = at;
        if (i + 1u < count) {
            // The run stops short of the corner, a quarter circle goes on.
            let before = link_point(i - 1u);
            let after = link_point(i + 1u);
            let r = min(corner, min(length(at - before), length(after - at)) * 0.5);
            let into_ = link_way(before, at);
            let away = link_way(at, after);
            end = at - into_ * r;
            next = at + away * r;
            let off = q - (end + away * r);
            if (dot(off, into_) >= 0.0 && dot(off, away) <= 0.0) {
                d = min(d, abs(length(off) - r));
            }
        }
        d = min(d, link_segment(q, from_, end));
        from_ = next;
    }
    return d;
}

// How far along the path the nearest point to `q` is.
fn link_along(q: vec2<f32>, count: u32) -> f32 {
    var best = 1e9;
    var at = 0.0;
    var gone = 0.0;
    for (var i = 1u; i < count; i += 1u) {
        let a = link_point(i - 1u);
        let b = link_point(i);
        let run = length(b - a);
        let d = link_segment(q, a, b);
        if (d < best) {
            best = d;
            at = gone + clamp(dot(q - a, link_way(a, b)), 0.0, run);
        }
        gone += run;
    }
    return at;
}

fn shade(p: ShadeInput) -> vec4<f32> {
    let color = param(0u);
    let line = param(1u);
    let kind = param(2u);
    let count = min(u32(line.x), 6u);
    if (count < 2u) {
        return vec4<f32>(0.0);
    }
    let unit = p.size.x / max(line.w, 1e-3);
    let q = p.px / unit;
    var d = link_path(q, count, line.y);

    // Where rows point from: a crow's foot for many, a bar for one.
    let a = link_point(0u);
    let out_ = sign(link_point(1u).x - a.x);
    if (kind.x > 0.5) {
        let heel = vec2<f32>(a.x + out_ * 10.0, a.y);
        d = min(d, link_segment(q, heel, vec2<f32>(a.x, a.y - 5.0)));
        d = min(d, link_segment(q, heel, vec2<f32>(a.x, a.y + 5.0)));
    } else {
        let x = a.x + out_ * 6.0;
        d = min(d, link_segment(q, vec2<f32>(x, a.y - 5.0), vec2<f32>(x, a.y + 5.0)));
    }
    // Where they point at: a bar, and a ring when they may point at none.
    let b = link_point(count - 1u);
    let back = sign(link_point(count - 2u).x - b.x);
    let x = b.x + back * 6.0;
    d = min(d, link_segment(q, vec2<f32>(x, b.y - 5.0), vec2<f32>(x, b.y + 5.0)));
    if (kind.y > 0.5) {
        let ring = length(q - vec2<f32>(b.x + back * 13.0, b.y)) - 3.5;
        d = select(min(d, abs(ring)), abs(ring), ring < 0.0);
    }

    let half = max(line.z * unit, kind.z * p.scale) * 0.5;
    let on = clamp(half + 0.5 - d * unit, 0.0, 1.0);
    if (kind.w > 0.5) {
        // Short lights with a tail, one every so often.
        let phase = fract(p.time * 0.9 - link_along(q, count) / 130.0);
        let lit = exp(-phase * 5.0);
        let halo = exp(-max(d * unit - half, 0.0) / (4.0 * p.scale)) * 0.45 * lit;
        let a = max(color.a * on, halo);
        return vec4<f32>(mix(color.rgb, vec3<f32>(1.0), 0.75 * lit * on), a);
    }
    return vec4<f32>(color.rgb, color.a * on);
}
