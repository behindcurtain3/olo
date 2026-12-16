// Night Shift. The first eight rows hold the viewport, ring transform,
// offsets and inks. World Y points up. Projected Z is magnification.
var<storage, read> b_scene: array<vec4<f32>>;

const TAU = 6.28318530718;
const EYE = vec3f(0.0, 0.0, 1900.0);

fn project(p: vec3f) -> vec3f {
    let f = EYE.z / (EYE.z - p.z);
    return vec3f(p.xy * f, f);
}

fn clip(p: vec3f) -> vec4f {
    let view = b_scene[0];
    return vec4f(2.0 * view.z * p.xy / view.xy, 0.98 - 0.16 * p.z, 1.0);
}

fn rgb(colour: f32) -> vec3f {
    let c = u32(colour);
    return vec3f(vec3u(c >> 16u, (c >> 8u) & 255u, c & 255u)) / 255.0;
}

fn bell(x: f32, width: f32) -> f32 {
    let u = x / width;
    return exp(-u*u);
}

fn corner(i: u32) -> vec2u {
    let j = i % 6u;
    return vec2u(select(0u,1u,j == 1u || j == 2u || j == 4u), select(0u,1u,j == 2u || j >= 4u));
}

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(4.0 * vec2f(f32(i & 1u), f32(i >> 1u)) - 1.0, 1.0, 1.0);
}

fn field(p: vec2u) -> vec2f {
    let pair = b_scene[8u + p.y*48u + p.x/2u];
    return select(pair.xy, pair.zw, (p.x & 1u) == 1u);
}

fn falloff(uv: vec2f) -> f32 {
    let f = max(0.0, 1.0 - dot(uv, uv)*0.25);
    return f*f*f*f;
}

// The three finest octaves move with the sky. Hash all four corners at
// once, using separate bytes for the cloud density and the colour field.
fn dust(p: vec2f) -> vec2f {
    let cell = vec2u(p);
    let delta = vec2u(0x1f123bb5u,0x05491333u);
    let seed = cell.x*delta.x + cell.y*delta.y;
    var h = vec4u(seed) + vec4u(0u,delta.x,delta.y,delta.x+delta.y);
    h = (h ^ (h >> vec4u(16u))) * vec4u(0x7feb352du);
    h = (h ^ (h >> vec4u(15u))) * vec4u(0x846ca68bu);
    let u = fract(p);
    let f = u*u*(3.0-2.0*u);
    let weights = vec4f(1.0-f.x,f.x,1.0-f.x,f.x)*vec4f(1.0-f.y,1.0-f.y,f.y,f.y);
    let a = vec4f(h >> vec4u(24u));
    let b = vec4f((h >> vec4u(16u)) & vec4u(255u));
    return vec2f(dot(a,weights),dot(b,weights))/255.0 - 0.5;
}

@fragment
fn fs_sky(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let view = b_scene[0];
    let px = pos.xy - 0.5*view.xy;
    let drift = vec2f(85.0*b_scene[1].w, 55.0*b_scene[2].w);
    let uv = (px + drift*view.z) / view.xy;
    let p = uv*vec2f(80.0,52.0) + vec2f(47.5,31.5);
    let base = vec2u(p);
    let f = fract(p);
    let base_cloud = mix(mix(field(base), field(base+vec2u(1,0)), f.x),
                 mix(field(base+vec2u(0,1)), field(base+vec2u(1,1)), f.x), f.y);
    let cloud = uv*vec2f(3,1.9) + vec2f(3,4);
    let nm = base_cloud + dust(cloud*32.0)*vec2f(0.105,0.095)
        + dust(cloud*64.0)*vec2f(0.067,0.059) + dust(cloud*128.0)*vec2f(0.043,0.037);
    let band = bell(uv.y + 0.65*uv.x - 0.29*nm.y, 0.22);
    let fog = max(0.0, nm.x + 0.66);
    let hue = smoothstep(0.0,1.0,0.52 + uv.x*1.2 + nm.y);
    let nebula = mix(vec3f(45,19,98), vec3f(0,84,131), hue) * band*fog*fog;
    let sky = vec3f(3,6,24) + vec3f(7,9,18)*(1.0+nm.x) + nebula;
    let vignette = 1.0 - 0.58*saturate(2.0*dot(uv*uv,vec2f(1,0.8)));
    let delta = px*vec2f(1,-1)/view.z - b_scene[1].xy;
    let halo = vec3f(4,29,95)*falloff(delta/354.0);
    // Dither the darkest gradients by one display level.
    let grain = fract(52.9829189*fract(dot(pos.xy,vec2f(0.06711056,0.00583715)))) - 0.5;
    return vec4f((sky*vignette + halo + grain)/255.0,1.0);
}

struct Glow {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) colour: vec3f,
    @location(2) spark: f32,
}

fn glow(i: u32, p: vec3f, r: f32, colour: vec3f, spark: bool) -> Glow {
    let k = b_scene[0].z;
    let uv = (vec2f(corner(i))*2.0-1.0) * select(2.0,10.0,spark);
    let radius = max(r,0.65/k);
    let strength = min(1.0,r/radius);
    return Glow(clip(vec3f(p.xy + uv*radius, p.z)), uv, colour*strength, select(0.0,1.0,spark));
}

@vertex
fn vs_stars(@builtin(vertex_index) i: u32) -> Glow {
    let view = b_scene[0];
    let star = b_scene[u32(b_scene[5].x) + i/6u];
    let span = view.xy/view.z;
    let offset = star.xy*(span + vec2f(500,400)) - vec2f(250,200) - 0.5*span;
    let drift = vec2f(110.0*b_scene[1].w,80.0*b_scene[2].w)*star.z;
    let p = (offset - drift)*vec2f(1,-1);
    let flash = 0.58 + 0.42*cos(floor(star.w/256.0)*view.w + fract(star.w)*TAU);
    let tint = f32(u32(star.w) & 255u)/255.0;
    let colour = mix(rgb(0x70bcff),rgb(0xffedcd),tint)*(0.09 + flash*star.z*0.44);
    let spark = star.z > 1.83;
    return glow(i,vec3f(p,0.01),select(star.z,1.36*star.z,spark),colour,spark);
}

@vertex
fn vs_lights(@builtin(vertex_index) i: u32) -> Glow {
    let idx = u32(b_scene[6].z) + (i/6u)*2u;
    let p = b_scene[idx];
    let c = b_scene[idx+1u];
    return glow(i,p.xyz,p.w,rgb(c.x)*c.y,c.z>0.5);
}

@fragment
fn fs_glow(g: Glow) -> @location(0) vec4f {
    var intensity = falloff(g.uv);
    if g.spark > 0.5 {
        intensity += 0.19*falloff(g.uv*0.2);
        intensity += 0.49*(falloff(g.uv/vec2f(4,0.42)) + falloff(g.uv/vec2f(0.42,4)));
    }
    return vec4f(g.colour*intensity,1.0);
}

// Each window leaves six narrow lines with one diffuse wake behind them.
struct Trail {
    @builtin(position) pos: vec4f,
    @location(0) colour: vec3f,
    @location(1) distance: f32,
}

@vertex
fn vs_trails(@builtin(vertex_index) i: u32) -> Trail {
    let paths = vec4u(b_scene[6]);
    let q = corner(i);
    let segment = i/6u;
    let index = segment/(paths.w-1u);
    let id = index/7u;
    let lane = index%7u;
    let j = segment%(paths.w-1u) + q.x;
    let row = paths.y + (id*paths.w+j)*2u;
    let p = b_scene[row];
    let n = b_scene[row+1u];
    let ink = rgb(b_scene[7][id]);
    let haze = lane==6u;
    let shift = select((f32(lane)-2.5)*0.4,-0.2,haze);
    let r = select(1.73,13.0,haze);
    let width = max(r,0.65/b_scene[0].z);
    let d = 4.0*f32(q.y)-2.0;
    let xy = p.xy+n.xy*(shift*n.w+d*width);
    let colour = select(mix(ink,vec3f(1.0),0.19)*1.31,ink*0.23,haze);
    return Trail(clip(vec3f(xy,p.z)),colour*(p.w*r/width),d);
}

@fragment
fn fs_trails(t: Trail) -> @location(0) vec4f {
    let h = max(0.0,1.0-0.25*t.distance*t.distance);
    return vec4f(t.colour*h*h*h*h*sqrt(h),1.0);
}

struct Surface {
    @builtin(position) pos: vec4f,
    @location(0) colour: vec4f,
}

@fragment
fn fs_surface(s: Surface) -> @location(0) vec4f {
    return s.colour;
}

fn radial_at(slice: u32) -> vec3f {
    let slices = u32(b_scene[5].z);
    let a = TAU*f32(slice%slices)/f32(slices);
    return b_scene[2].xyz*cos(a) + b_scene[3].xyz*sin(a);
}

fn section(j: u32) -> vec4f {
    return b_scene[u32(b_scene[5].y)+j];
}

fn enamel_sample(radial: vec3f, j: u32) -> Surface {
    let q = section(j);
    let p = b_scene[1].xyz + radial*q.x + b_scene[4].xyz*q.y;
    let axis = normalize(radial);
    let n = normalize(radial*sin(q.z) + b_scene[4].xyz*cos(q.z));
    let eye = normalize(EYE-p);
    let key = normalize(vec3f(-0.5,0.87,0.5));
    let rim = 1.0-saturate(dot(n,eye));
    let refl = reflect(-eye,n);
    let h = saturate(dot(refl,normalize(vec3f(-0.67,0.65,0.18))));
    let shine = 0.67*pow(h,18.0) + 0.72*pow(h,170.0)
        + 0.42*bell(refl.y-0.58,0.045)*saturate(-refl.x*2.0)
        + 0.62*bell(refl.x-0.78,0.075)*saturate(refl.y+0.2);
    var c = rgb(q.w)*(0.84+0.20*dot(n,key)+0.14*axis.y);
    if j >= 26u || j < 3u {
        c *= 0.97 - 0.23*axis.x;
    }
    if j >= 7u && j <= 12u {
        c.x = min(1.0,c.x*1.35);
    }
    let tint = select(vec3f(255,242,155),vec3f(170,226,255),j>=14u && j<=22u);
    c = mix(c,tint/255.0,0.23*rim*rim);
    c = mix(c,vec3f(1.0),saturate(shine));
    if j>=15u && j<=18u {
        let light = saturate(dot(axis,key));
        c += vec3f(116,179,225)*(bell(q.x-221.0,3.0)*light*light/255.0);
    }
    if j==16u {
        c = mix(c,vec3f(1.0),0.24*saturate(axis.y*4.0));
    }
    if j==22u {
        c = mix(c,vec3f(1.0),0.57*saturate(-axis.y*3.0));
    }
    return Surface(clip(project(p)),vec4f(c,1.0));
}

fn rim_normal(radial: vec3f, p: vec3f) -> vec2f {
    let tangent = cross(b_scene[4].xyz,radial);
    let dir = tangent.xy + project(p).xy*(tangent.z/EYE.z);
    return normalize(vec2f(dir.y,-dir.x));
}

fn enamel(radial: vec3f, j: u32) -> Surface {
    let base_tone = enamel_sample(radial,j);
    // Where the bevel turns away, several contrasting stripes can project
    // into one pixel. Mix only the colours that are that close on screen.
    if (j>=12u && j<=15u) || (j>=22u && j<=26u) {
        let p = b_scene[1].xyz + radial*section(j).x + b_scene[4].xyz*section(j).y;
        let normal = rim_normal(radial,p)*0.5*b_scene[0].xy;
        let left = enamel_sample(radial,j-1u);
        let right = enamel_sample(radial,j+1u);
        let dl = abs(dot(left.pos.xy-base_tone.pos.xy,normal));
        let dr = abs(dot(right.pos.xy-base_tone.pos.xy,normal));
        let a = 0.4*(1.0-smoothstep(0.0,1.35,dl));
        let b = 0.4*(1.0-smoothstep(0.0,1.35,dr));
        return Surface(base_tone.pos,base_tone.colour*(1.0-a-b)+left.colour*a+right.colour*b);
    }
    return base_tone;
}

@vertex
fn vs_ring(@builtin(vertex_index) i: u32) -> Surface {
    let q = corner(i);
    let cell = i/6u;
    return enamel(radial_at(cell/27u + q.y), cell%27u + q.x);
}

// One panel describes an extruded rounded rectangle. Its three perimeters
// are the back, the shoulder of the bevel and the painted face.
struct Panel {
    centre: vec4f,
    x: vec4f,
    y: vec4f,
    z: vec4f,
    paint: vec4f,
}

fn panel_at(index: u32) -> Panel {
    let start = u32(b_scene[u32(b_scene[3].w)+index].x);
    return Panel(b_scene[start],b_scene[start+1u],b_scene[start+2u],b_scene[start+3u],b_scene[start+4u]);
}

fn arc_at(index: u32) -> vec4f {
    let steps = u32(b_scene[5].w);
    let j = (index/steps)%4u;
    let a = TAU*0.25*(f32(j)+f32(index%steps)/f32(steps-1u));
    return vec4f(cos(a),sin(a),select(-1.0,1.0,j==0u || j==3u),select(-1.0,1.0,j<2u));
}

fn face(m: Panel, arc: vec4f, level: u32) -> Surface {
    let r = m.y.w;
    let bevel = m.paint.w;
    let dim = vec2f(m.centre.w,m.x.w);
    let d = arc.zw*(dim*0.5-r)+arc.xy*(r-select(0.0,bevel,level==2u));
    let z = select(select(-m.z.w,-bevel,level==1u),0.0,level==2u);
    let p = m.centre.xyz + m.x.xyz*d.x + m.y.xyz*d.y + m.z.xyz*z;
    let n = normalize(m.x.xyz*arc.x+m.y.xyz*arc.y);
    let key = n.y*0.55-n.x*0.32;
    var c = rgb(m.paint.z)*(0.57+key*0.45);
    if level==1u {
        c = mix(rgb(m.paint.z),vec3f(1.0),saturate(key+0.24));
    } else if level==2u {
        c = mix(rgb(m.paint.y),rgb(m.paint.x),saturate(0.5+d.y/dim.y));
    }
    return Surface(clip(project(p)),vec4f(c,1.0));
}

@vertex
fn vs_panels(@builtin(vertex_index) i: u32) -> Surface {
    let edge = i/15u;
    let m = panel_at(edge/(4u*u32(b_scene[5].w)));
    let j = i%15u;
    if j<12u {
        let q = corner(j);
        return face(m,arc_at(edge+q.x),j/6u+q.y);
    }
    if j==12u {
        let c = mix(rgb(m.paint.x),rgb(m.paint.y),0.5);
        return Surface(clip(project(m.centre.xyz)),vec4f(c,1.0));
    }
    return face(m,arc_at(edge+j-13u),2u);
}

// The alpha pass extends the visible contours by one native pixel. Depth
// rejects the hidden edges, including the inside of the ring on a steep bank.
fn fringe(s: Surface, normal: vec2f, side: u32) -> Surface {
    let width = f32(side);
    let delta = normal*(2.4*width/b_scene[0].xy);
    return Surface(s.pos+vec4f(delta,-0.000005,0.0),vec4f(s.colour.xyz,1.0-width));
}

fn ring_edge(radial: vec3f, outer: bool, side: u32) -> Surface {
    let axis = b_scene[4].xyz;
    let origin = b_scene[1].xyz;
    let camera = (EYE-origin)/dot(axis,axis);
    let eye = vec2f(dot(camera,radial),dot(camera,axis));
    // Find the two extreme viewing angles in this radial cross section.
    let signum = select(-1.0,1.0,outer);
    var best = -1e6;
    var j = 0u;
    for (var k = 0u; k<27u; k++) {
        let q = section(k);
        let slope = signum*(q.x-eye.x)/(eye.y-q.y);
        if slope>best {
            best = slope;
            j = k;
        }
    }
    let p = origin + radial*section(j).x + axis*section(j).y;
    return fringe(enamel(radial,j),signum*rim_normal(radial,p),side);
}

@vertex
fn vs_rim(@builtin(vertex_index) i: u32) -> Surface {
    let q = corner(i);
    let index = i/6u;
    let slices = u32(b_scene[5].z);
    if index<2u*slices {
        return ring_edge(radial_at(index+q.x),index<slices,q.y);
    }
    let edge = index - 2u*slices;
    let m = panel_at(edge/(4u*u32(b_scene[5].w)));
    let arc = arc_at(edge+q.x);
    let n = m.x.xyz*arc.x+m.y.xyz*arc.y;
    let tangent = m.y.xyz*arc.x-m.x.xyz*arc.y;
    let back = face(m,arc,0u);
    let front = face(m,arc,1u);
    let dir = tangent.xy + (front.pos.xy*b_scene[0].xy)*(0.5*tangent.z/(EYE.z*b_scene[0].z));
    let normal = vec2f(dir.y,-dir.x)/max(length(dir),0.00001);
    let outward = select(-normal,normal,dot(normal,n.xy)>=0.0);
    if dot((back.pos.xy-front.pos.xy)*b_scene[0].xy,outward)>0.0 {
        return fringe(back,outward,q.y);
    }
    return fringe(front,outward,q.y);
}


// A one-unit bevel can be narrower than a device pixel. Cover the whole
// inlay with one quad and evaluate its rounded edge at the pixel centre.
struct Inlay {
    @builtin(position) pos: vec4f,
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) shape: vec4f,
    @location(2) @interpolate(flat) paint: vec4f,
    @location(3) @interpolate(flat) key: vec2f,
}

@vertex
fn vs_inlay(@builtin(vertex_index) i: u32) -> Inlay {
    let m = panel_at(u32(b_scene[4].w)+i/6u);
    let half_size = vec2f(m.centre.w,m.x.w)*0.5;
    let pad = 1.5 / (length(m.x.xyz)*b_scene[0].z*project(m.centre.xyz).z);
    let local = (vec2f(corner(i))*2.0-1.0)*(half_size+pad);
    let p = m.centre.xyz + m.x.xyz*local.x + m.y.xyz*local.y;
    let light = vec3f(-0.32,0.55,0.0);
    let key = vec2f(dot(light,normalize(m.x.xyz)),dot(light,normalize(m.y.xyz)));
    // A varying W preserves the position of a detail on a banked face.
    let q = project(p);
    return Inlay(clip(q)/q.z,local,vec4f(half_size,m.y.w,m.paint.w),m.paint,key);
}

@fragment
fn fs_inlay(d: Inlay) -> @location(0) vec4f {
    let q = abs(d.local)-d.shape.xy+d.shape.z;
    let outside = max(q,vec2f(0.0));
    let sd = length(outside)+min(max(q.x,q.y),0.0)-d.shape.z;
    let pixel = max(fwidth(sd),0.0001);
    let side = select(vec2f(0,1),vec2f(1,0),q.x>q.y);
    let n = select(side,outside/max(length(outside),0.0001),max(q.x,q.y)>0.0)*sign(d.local);
    let gloss = mix(rgb(d.paint.z),vec3f(1.0),saturate(dot(n,d.key)+0.24));
    let paint = mix(rgb(d.paint.y),rgb(d.paint.x),saturate(0.5+0.5*d.local.y/d.shape.y));
    let bevel = saturate(0.5+(-sd-0.5*d.shape.w)/max(pixel,d.shape.w));
    return vec4f(mix(gloss,paint,bevel),saturate(0.5-sd/pixel));
}
