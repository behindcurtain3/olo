// Rows 0 and 1 hold the viewport, sky and ridge sample count. Rows
// 2 to 5 describe the current gust. The remaining rows run from the
// horizon to the nearest dune. All positions here use device pixels.
var<storage, read> b_scene: array<vec4<f32>>;

fn square(x: f32) -> f32 { return x*x; }
fn bell(x: f32) -> f32 { return exp(-x*x); }

fn hash(seed: u32) -> u32 {
    var n = seed;
    n = (n ^ (n >> 16u)) * 0x7feb352du;
    n = (n ^ (n >> 15u)) * 0x846ca68bu;
    return n ^ (n >> 16u);
}

fn random(seed: u32) -> f32 {
    return f32(hash(seed) >> 8u) / 16777216.0;
}

fn noise(seed: u32) -> f32 {
    return 1.5 * (random(seed) + random(seed+1u) + random(seed+2u) - 1.5);
}

fn crest(u: f32, layer: u32) -> vec4f {
    let count = u32(b_scene[1].y);
    let x = saturate(u) * f32(count);
    let i = min(u32(x), count-1u);
    let j = 6u + layer*(count+1u) + i;
    return mix(b_scene[j], b_scene[j+1u], x-f32(i));
}

@vertex
fn vs_land(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32(i&1u),f32(i>>1u))*4.0 - 1.0, 0.95, 1.0);
}

fn sky(v: f32, dx: f32, day: f32) -> vec3f {
    let top = mix(vec3f(3,10,40),vec3f(21,73,160),day);
    let base = mix(vec3f(16,49,120),vec3f(91,161,255),day);
    var c = mix(top,base,smoothstep(0.0,0.69,v));
    let hot = bell(dx/0.34);
    c += vec3f(98,78,52)*bell((v-0.62)/0.34)*(0.44+0.56*day)*bell(dx/0.64);
    c += vec3f(140,54,-51)*bell((v-0.615)/0.142)*(0.73+0.27*day)*hot;
    c += vec3f(108,58,-74)*bell((v-0.614)/0.063)*bell(dx/0.12);
    c = mix(c,mix(vec3f(255,171,42),vec3f(255,218,98),day),0.74*hot*bell((v-0.603)/0.105));
    return clamp(c,vec3f(0,0,17),vec3f(255,236,255));
}

const SHADOW = array<vec3f,6>(vec3f(39,64,120),vec3f(23,47,106),vec3f(9,34,85),vec3f(7,23,68),vec3f(3,14,49),vec3f(2,11,39));
const BLUE = array<vec3f,6>(vec3f(84,125,195),vec3f(36,82,162),vec3f(17,57,129),vec3f(6,48,128),vec3f(2,23,85),vec3f(2,15,60));
const LIT = array<vec3f,6>(vec3f(86,136,222),vec3f(67,123,208),vec3f(35,103,213),vec3f(17,87,218),vec3f(6,73,210),vec3f(19,74,211));

@fragment
fn fs_land(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let view = b_scene[0];
    let phase = view.z;
    let day = view.w;
    let uv = p.xy/view.xy;
    let u = uv.x;
    let dx = u - b_scene[1].x;
    let grain = random(u32(p.x)+u32(p.y)*u32(view.x)) - 0.5;
    var front = vec3f(0.0);
    var left = 1.0;
    // Accumulate coverage from the nearest surface first. Distance
    // normal to the crest keeps a steep ridge smooth in portrait.
    if uv.y >= 0.47 {
        for (var layer=5; layer>=0; layer--) {
            let l = u32(layer);
            let s = crest(u,l);
            let distance = uv.y - s.x;
            let cover = saturate(distance*view.y/s.w+0.5);
            if cover <= 0.0 { continue; }
            let d = max(0.0,distance);
            let bright = s.y;
            let key = s.z*(0.82+0.18*day);
            let shadow = mix(SHADOW[l],BLUE[l],day);
            let light = LIT[l]*(0.56+0.42*day+0.24*bright);
            var colour = mix(shadow,light,1.0/(1.0+d*select(19.0,14.0,l>2u)));
            if l<=1u {
                let gold = select(vec3f(255,182,45),vec3f(255,187,62),l==0u);
                colour = mix(colour,gold,key*(1.0-4.0*d)*(0.93-0.18*f32(l)));
            } else {
                colour += vec3f(32,30,16)*bell(dx/0.48)*bright/(1.0+31.0*d);
                let ripple = sin(19.0*u+4.0*d+f32(l)+phase);
                let r = d*(660.0+100.0*ripple)+31.0*u+sin(33.0*u-3.0*phase)*1.2+2.2*ripple-4.0*phase;
                let a = sin(r) + 0.29*sin(2.0*r+0.8);
                let lines = a*bright*min(1.0,view.y/760.0)*(0.56+0.44*sin(52.0*u-5.0*phase))/(1.0+40.0*d);
                colour += vec3f(3.5,7.2,11.2)*(lines+0.37*grain);
            }
            let sharp = 1.0/(1.0+d*select(77.0,110.0,l>1u));
            let rim = mix(vec3f(19,75,102),vec3f(145,95,37),key);
            colour += rim*(0.22+0.68*bright)*square(sharp);
            colour += vec3f(48,57,65)*(0.67/(1.0+square(1100.0*d)))*(0.45+key);
            front += colour*(left*cover);
            left *= 1.0-cover;
            if left <= 0.0 { break; }
        }
    }
    if left>0.0 { front += sky(uv.y,dx,day)*left; }
    return vec4f((front+grain)/255.0,1.0);
}

struct Dust {
    @builtin(position) pos: vec4f,
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) density: f32,
}

fn hidden() -> Dust {
    return Dust(vec4f(2,2,0,1),vec2f(0),0.0);
}

// Integrate a grain over a short streak along its tangent. Widen the
// faintest grains to give the sand a fine translucent veil in motion.
fn streak(i: u32, centre: vec2f, delta: vec2f, density: f32, veil: bool) -> Dust {
    let view = b_scene[0].xy;
    // One triangle encloses a disk. The triangle's three vertices
    // share the trajectory, halving the work of projecting a quad.
    let j = i%3u;
    let vertex = select(vec2f(select(-1.732051,1.732051,j==1u),-1.0),vec2f(0.0,2.0),j==2u);
    let direction = normalize(delta+vec2f(0.0001,0.0));
    let crosswind = vec2f(-direction.y,direction.x);
    let width = select(max(1.08,min(view.y,view.x*1.04)/1320.0),max(2.4,min(view.y,view.x*1.04)/95.0),veil);
    let span = vec2f(width+length(delta),width);
    let corner = vertex*span;
    let at = centre + corner.x*direction + corner.y*crosswind;
    let position = vec4f((at/view-0.5)*vec2f(2,-2),0.5,1.0);
    return Dust(position,vertex,density/(span.x*span.y));
}

@fragment
fn fs_dust(g: Dust) -> @location(0) vec4f {
    let r = dot(g.local,g.local);
    let a = g.density*max(0.0,exp(-3.6*r)-0.027);
    let warm = mix(vec3f(1.0,0.79,0.51),vec3f(1.0,0.962,0.82),saturate(0.55+0.37*a));
    return vec4f(warm,a/(1.0+a));
}

// Saltation. Every grain makes a whole number of hops per loop and
// disappears behind any closer ridge that crosses its path.
@vertex
fn vs_breeze(@builtin(vertex_index) i: u32) -> Dust {
    let view = b_scene[0];
    let phase = view.z;
    let layer = 1u + (i/3u)%5u;
    let l = f32(layer);
    let seed = (i/15u)*17u+layer*171751u;
    let a = fract(random(seed) + b_scene[1].z*(floor(random(seed+1u)*7.0)+12.0+l)/36.0);
    let x = random(seed+2u)*1.2-0.17+a*(0.052+random(seed+3u)*0.094);
    if x<0.0 || x>=1.0 { return hidden(); }
    let power = 0.5+0.5*sin(22.0*x+2.0*sin(13.0*x-3.0*phase)-7.0*phase-2.0*l);
    let lift = (0.006+0.046*square(power))*square(random(seed+4u))*(1.0+0.24*sin(63.0*x-11.0*phase));
    let hop = 4.0*a*(1.0-a);
    let y = crest(x,layer).x - lift*hop;
    for (var j = layer+1u; j<6u; j++) {
        if y>crest(x,j).x { return hidden(); }
    }
    let alpha = (0.076+0.184*power)*hop*random(seed+5u);
    let mass = alpha*b_scene[1].w*select(1.0,1.63,layer==1u);
    return streak(i,vec2f(x,y)*view.xy,vec2f(0.00052,-0.00022)*view.xy,2.74*mass,false);
}
// Each current picks up grains over several seconds. The first grains
// have turned through most of a revolution when the last ones arrive.
@vertex
fn vs_gust(@builtin(vertex_index) i: u32) -> Dust {
    let view = b_scene[0].xy;
    let age = b_scene[2].x;
    let id = b_scene[2].y;
    let seed = 80813u + (i/3u+9411u*u32(id))*23u;
    let birth = random(seed)*(4.78-0.105*id);
    let a = age-birth;
    if a<=0.0 { return hidden(); }
    let b = noise(seed+1u);
    let c = noise(seed+4u);
    let d = noise(seed+7u);
    let e = noise(seed+10u);
    let f = noise(seed+13u);
    let grit = random(seed+16u);
    let drift = smoothstep(0.0,3.14,age-6.61+0.51*d+0.16*c);
    var life = smoothstep(0.0,0.71,a)*(1.0-smoothstep(0.0,3.63,age-6.42+0.54*d));
    life *= (1.0-smoothstep(9.23,10.51,age))*smoothstep(0.0,0.55,birth)*smoothstep(0.0,0.52,4.82-0.105*id-birth);
    if life<=0.0 { return hidden(); }

    let eddy = b_scene[3];
    let ca = b_scene[4].x;
    let sa = b_scene[4].y;
    let speed = b_scene[4].z;
    let travel = b_scene[4].w;
    let source = b_scene[2].z + speed*(birth-8.0) + (0.033*c+0.009*d+0.036*sin(0.81*birth))*travel;
    let y0 = crest(source,u32(b_scene[2].w)).x;
    let slide = smoothstep(0.0,2.17+0.19*b,a-0.09);
    let theta = (a-1.78)*(1.19+0.041*id)+0.124*c+0.057*d;
    // Adjacent grains travel in filaments, with a little turbulence
    // within each filament. The gust tilts towards the viewer.
    let lane = round(b*4.0)*0.25+0.039*e;
    let bend = theta+lane*0.28+id;
    let arc = theta+0.11*sin(2.0*bend+0.43*age)+0.04*sin(4.0*bend-0.74*age);
    let cs = cos(arc);
    let sn = sin(arc);
    let depth = cs*b_scene[5].x+lane*0.28;
    let turbulence = 0.053*sin(3.0*bend+0.49*age)+0.038*sin(5.0*bend-0.79*age)+0.021*sin(12.0*bend+0.63*age);
    let thickness = 0.012 + 0.024*square(sin(2.0*bend-age*0.85))+0.14*drift;
    let radius = 1.0 + thickness*d + 0.148*lane + turbulence + 0.013*e + 0.085*sin(3.0*lane+2.0*arc-0.71*age);
    let x = sn*radius;
    let y = cs*eddy.w*radius;
    let orbit = eddy.xy + eddy.z*vec2f(ca*x-sa*y,sa*x+ca*y)/(1.0-0.084*depth*radius);
    let start = view*vec2f(source+a*speed*1.63,y0-(0.068+0.009*e)*a);
    var centre = mix(start,orbit,slide);
    centre.y += eddy.z*0.049*(1.0-slide)*sin(5.0*lane+3.0*a);

    // The wind tears the lower arc open and carries its grains away.
    centre.x += view.x*travel*drift*(0.235+0.075*b+0.047*d+0.034*f);
    centre.y += eddy.z*drift*(0.39*f+0.38*sin(3.0*bend-2.0*age)+0.23*e);
    let outflow = square(f)*0.065*square(sin(2.0*bend-age*0.6));
    centre.x += eddy.z*(outflow*2.2+slide*0.1*sin(2.0*bend+lane-0.32*age));
    centre.y += eddy.z*(outflow*0.27+0.051*sin(6.0*lane+2.0*bend+0.7*age))*slide;
    let stream = 0.36+0.64*square(sin(lane*8.7+bend-0.78*age));
    let alpha = (0.017+square(square(grit))*0.67)*life*(0.63+0.22*depth)*stream*(1.02+0.18*id);
    let tangent = vec2f(ca*cs+sa*sn*eddy.w,sa*cs-ca*sn*eddy.w);
    let velocity = vec2f(speed*view.x,-(1.0-slide)*view.y*0.09)+slide*eddy.z*1.19*tangent;
    let veil = (i/3u)%7u == 0u;
    let mass = b_scene[5].y*alpha*select(2.2,14.0,veil);
    return streak(i,centre,velocity*0.0033,mass,veil);
}
