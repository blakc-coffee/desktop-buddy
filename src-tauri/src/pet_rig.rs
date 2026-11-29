// Rigged reference art: the approved PNG is drawn as three pieces (head, body, tail) so the pet
// can tilt its head, wag, breathe, squash and hop. The pieces are sub-rectangles of the sprite
// already in memory; the rig adds a few numbers per pet and no extra images.

/// A short scene the pet acts out in response to something the user did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Scene {
    /// The cursor rubs back and forth over its head.
    Pet,
    /// Focus mode minimized a blocked app: the pet swats it away.
    Swat,
    /// A to-do was checked off: a treat drops in and gets eaten.
    Eat,
}

impl Scene {
    pub const ALL: [Self; 3] = [Self::Pet, Self::Swat, Self::Eat];
    pub const fn duration_ms(self) -> u64 {
        match self {
            Self::Pet => 2400,
            Self::Swat => 2600,
            Self::Eat => 2800,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Eyes {
    #[default]
    Open,
    Closed,
    Happy,
}

/// How each piece moves this frame. Offsets are in source-art pixels (about 0.2 screen px each).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RigPose {
    pub head_rot: f32,
    pub head_dx: f32,
    pub head_dy: f32,
    pub tail_rot: f32,
    /// Vertical squash of the body: 0 = none, negative = squashed, positive = stretched.
    pub squash: f32,
    /// Whole-pet hop, negative = up.
    pub lift: f32,
    pub eyes: Eyes,
    pub band: bool,
    /// Seconds, drives the headband knot flutter.
    pub clock: f32,
    /// Front paws, as offsets from where they rest; None draws no paws.
    pub paws: Option<[(f32, f32); 2]>,
    /// The treat on the floor: (drop height, bites taken).
    pub treat: Option<(f32, u8)>,
}

impl RigPose {
    fn still(&self) -> bool {
        *self == Self::default()
    }
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}
fn seg(t: f32, a: f32, b: f32) -> f32 {
    ease((t - a) / (b - a))
}
fn bump(t: f32, a: f32, b: f32) -> f32 {
    (std::f32::consts::PI * ((t - a) / (b - a)).clamp(0.0, 1.0)).sin()
}
fn wave(t: f32, cycles: f32) -> f32 {
    (t * std::f32::consts::TAU * cycles).sin()
}

const EAT_CHOMPS: [(f32, f32); 3] = [(0.28, 0.4), (0.42, 0.54), (0.56, 0.68)];

/// Pose for `scene` at `t` (0..1 through the scene). `rub` is where the cursor is over the
/// head, -1 (left) to 1 (right), so the head leans into the hand.
pub fn scene_pose(scene: Scene, t: f32, rub: f32) -> RigPose {
    match scene {
        Scene::Pet => {
            let lean = seg(t, 0.0, 0.1) * (1.0 - seg(t, 0.85, 1.0));
            RigPose {
                head_rot: -9.0 * rub * lean,
                head_dy: -4.0 * rub.abs() * lean,
                tail_rot: 16.0 * wave(t, 3.0),
                squash: -0.025 * rub.abs() * lean,
                eyes: if t > 0.12 { Eyes::Happy } else { Eyes::Open },
                paws: Some([(0.0, 0.0); 2]),
                ..RigPose::default()
            }
        }
        Scene::Swat => {
            let look = seg(t, 0.12, 0.25) * (1.0 - seg(t, 0.7, 0.85));
            let wind = bump(t, 0.25, 0.38);
            let strike = bump(t, 0.36, 0.5);
            RigPose {
                head_rot: -8.0 * look,
                head_dx: 10.0 * look,
                tail_rot: 6.0 * wave(t, 1.0) + 18.0 * look,
                squash: -0.05 * wind + 0.03 * strike,
                lift: -55.0 * bump(t, 0.72, 0.86),
                eyes: if t > 0.72 { Eyes::Happy } else { Eyes::Open },
                paws: Some([(0.0, 0.0), (-10.0 * wind + 120.0 * strike, -40.0 * wind - 150.0 * strike)]),
                ..RigPose::default()
            }
        }
        Scene::Eat => {
            let dip = EAT_CHOMPS.iter().map(|&(a, b)| bump(t, a, b)).fold(0.0, f32::max);
            let bites = EAT_CHOMPS.iter().filter(|&&(a, b)| t > (a + b) / 2.0).count() as u8;
            let look = seg(t, 0.08, 0.2) * (1.0 - seg(t, 0.72, 0.8));
            let drop = (1.0 - seg(t, 0.0, 0.16)) * 560.0 + bump(t, 0.16, 0.24) * 22.0;
            RigPose {
                head_dy: 14.0 * look + 34.0 * dip,
                head_rot: -3.0 * dip,
                tail_rot: 10.0 * wave(t, if t > 0.7 { 2.0 } else { 1.0 }),
                squash: -0.03 * dip,
                lift: -45.0 * bump(t, 0.78, 0.92),
                eyes: if dip > 0.5 || t > 0.72 { Eyes::Happy } else { Eyes::Open },
                paws: Some([(10.0 * look, -6.0 * look), (-10.0 * look, -6.0 * look)]),
                treat: (bites < 3).then_some((drop, bites)),
                ..RigPose::default()
            }
        }
    }
}

/// During a focus session: a red headband, one slow breath every 3 s and a blink now and then.
pub fn focus_pose(seconds: f32) -> RigPose {
    let t = (seconds / 3.0).fract();
    let breathe = wave(t, 1.0);
    RigPose {
        head_dy: 2.0 * breathe,
        head_rot: 1.5 * breathe,
        tail_rot: 5.0 * wave(t, 1.0),
        squash: 0.03 * breathe,
        eyes: if (0.62..0.68).contains(&t) && (seconds / 3.0) as u32 % 2 == 0 { Eyes::Closed } else { Eyes::Open },
        band: true,
        clock: seconds,
        ..RigPose::default()
    }
}

/// The short word the pet says during a scene, shown on a small plate above its head.
pub fn scene_word(scene: Scene, t: f32) -> Option<&'static str> {
    match scene {
        Scene::Pet if t > 0.15 && t < 0.92 => Some("prrr"),
        Scene::Swat if t > 0.7 => Some("back to work!"),
        Scene::Eat if t < 0.25 => Some("task done!"),
        Scene::Eat if t > 0.74 => Some("yum!"),
        _ => None,
    }
}

/// Per-pet joints, in the approved PNG's own pixel coordinates.
struct RigSpec {
    neck: i32,
    /// Top row and right edge of the tail piece; keep the body's outline out of it.
    tail_top: i32,
    tail_x: i32,
    tail_pivot: (i32, i32),
    head_x: i32,
    eye_r: i32,
    paws: [(i32, i32); 2],
    band: (i32, i32),
    fish: bool,
}

fn rig_spec(pet: Appearance) -> Option<RigSpec> {
    Some(match pet {
        Appearance::Calico => RigSpec {
            neck: 664, tail_top: 634, tail_x: 518, tail_pivot: (522, 735), head_x: 640, eye_r: 30,
            paws: [(615, 797), (695, 797)], band: (492, 520), fish: true,
        },
        Appearance::Samoyed => RigSpec {
            neck: 668, tail_top: 644, tail_x: 530, tail_pivot: (535, 745), head_x: 640, eye_r: 20,
            paws: [(600, 782), (680, 782)], band: (520, 546), fish: false,
        },
        _ => return None,
    })
}

impl ReferencePet {
    fn opaque(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        let (cx, cy) = (x - self.bounds[0], y - self.bounds[1]);
        if cx < 0 || cy < 0 || cx >= self.width || cy >= self.height {
            return None;
        }
        let i = ((cy * self.width + cx) * 4) as usize;
        let p = &self.pixels[i..i + 4];
        (p[3] == 255).then(|| [p[0], p[1], p[2], p[3]])
    }
    /// Fur colour just above an eye (searching upward past the eye outline), used to paint
    /// closed or happy eyes over the open ones.
    fn fur_above(&self, x: i32, y: i32) -> COLORREF {
        (0..60).step_by(4)
            .filter_map(|dy| self.opaque(x, y - dy))
            .find(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 120)
            .map_or(rgb(250, 240, 225), |p| rgb(p[2], p[1], p[0]))
    }
    /// Left and right edge of the art on one row.
    fn row_span(&self, y: i32) -> (i32, i32) {
        let xs: Vec<i32> = (self.bounds[0]..self.bounds[2]).filter(|&x| self.opaque(x, y).is_some()).collect();
        (*xs.first().unwrap_or(&self.bounds[0]), *xs.last().unwrap_or(&self.bounds[2]))
    }
}

/// Maps source-art pixels to canvas tenths, matching `ReferencePet::destination`.
struct ArtMap {
    left: f32,
    top: f32,
    k: f32,
    bx: i32,
    by: i32,
}
impl ArtMap {
    fn new(sprite: &ReferencePet) -> Self {
        let [x, y, w, _] = sprite.destination();
        Self { left: x as f32, top: y as f32, k: w as f32 / sprite.width as f32, bx: sprite.bounds[0], by: sprite.bounds[1] }
    }
    fn x(&self, p: f32) -> i32 {
        (self.left + (p - self.bx as f32) * self.k).round() as i32
    }
    fn y(&self, p: f32) -> i32 {
        (self.top + (p - self.by as f32) * self.k).round() as i32
    }
    fn len(&self, v: f32) -> i32 {
        (v * self.k).round() as i32
    }
}

/// Multiplies a local transform (in canvas tenths) in front of the current world transform.
unsafe fn local(canvas: &Canvas, m11: f32, m12: f32, m21: f32, m22: f32, dx_tenths: f32, dy_tenths: f32) {
    let px = canvas.dpi as f32 / 960.0;
    let _ = ModifyWorldTransform(
        canvas.dc,
        Some(&XFORM { eM11: m11, eM12: m12, eM21: m21, eM22: m22, eDx: dx_tenths * px, eDy: dy_tenths * px }),
        MWT_LEFTMULTIPLY,
    );
}
unsafe fn shift(canvas: &Canvas, dx: f32, dy: f32) {
    local(canvas, 1.0, 0.0, 0.0, 1.0, dx, dy);
}
unsafe fn turn(canvas: &Canvas, degrees: f32, (px, py): (f32, f32)) {
    let (s, c) = degrees.to_radians().sin_cos();
    local(canvas, c, s, -s, c, px - px * c + py * s, py - px * s - py * c);
}
unsafe fn stretch_y(canvas: &Canvas, scale: f32, floor: f32) {
    local(canvas, 1.0, 0.0, 0.0, scale, 0.0, floor * (1.0 - scale));
}

/// Draws the pet as rigged pieces. Returns false when this pet has no rig or no art, so the
/// caller can fall back. A still pose draws the sprite in one piece, exactly as before.
unsafe fn draw_reference_rig(canvas: &Canvas, pet: Appearance, pose: &RigPose) -> bool {
    let (Some(spec), Some(sprite)) = (rig_spec(pet), reference_pet(pet)) else {
        return false;
    };
    if pose.still() {
        return draw_reference_pet(canvas, pet);
    }
    let map = ArtMap::new(sprite);
    let mut base = XFORM::default();
    let _ = GetWorldTransform(canvas.dc, &mut base);
    let floor = map.y(sprite.bounds[3] as f32) as f32;
    let lift = map.len(pose.lift) as f32;
    let squash = 1.0 + pose.squash;
    let restore = || {
        let _ = SetWorldTransform(canvas.dc, &base);
    };
    let body_space = || {
        restore();
        shift(canvas, 0.0, lift);
        stretch_y(canvas, squash, floor);
    };
    let tail_pivot = (map.x(spec.tail_pivot.0 as f32) as f32, map.y(spec.tail_pivot.1 as f32) as f32);
    let neck = (map.x(spec.head_x as f32) as f32, map.y(spec.neck as f32) as f32);
    let neck_shift = (neck.1 - floor) * (squash - 1.0);
    let [b0, b1, b2, b3] = sprite.bounds;
    with_sprite(canvas, sprite, |blit| {
        // Back to front: a strip of the tail root (fills the seam), the swinging tail, the body.
        body_space();
        blit(spec.tail_x - 12, spec.tail_top, spec.tail_x, b3);
        turn(canvas, pose.tail_rot, tail_pivot);
        blit(b0, spec.tail_top, spec.tail_x, b3);
        body_space();
        blit(spec.tail_x, spec.neck - 40, b2, b3);
        restore();
        shift(canvas, map.len(pose.head_dx) as f32, map.len(pose.head_dy) as f32 + neck_shift + lift);
        turn(canvas, pose.head_rot, neck);
        blit(b0, b1, b2, spec.neck);
    });
    // Head extras stay in the head's transform.
    draw_eyes(canvas, sprite, &spec, &map, pose.eyes);
    if pose.band {
        draw_headband(canvas, sprite, &spec, &map, pose.clock);
    }
    restore();
    shift(canvas, 0.0, lift);
    if let Some(paws) = pose.paws {
        for (&(x, y), (dx, dy)) in spec.paws.iter().zip(paws) {
            draw_paw(canvas, &map, x as f32 + dx, y as f32 + dy);
        }
    }
    restore();
    if let Some((drop, bites)) = pose.treat {
        draw_treat(canvas, &map, spec.fish, 630.0, b3 as f32 + 8.0 - drop, bites);
    }
    restore();
    true
}

/// Creates the sprite bitmap once and hands out a blitter for source rectangles given in the
/// approved PNG's pixel coordinates.
unsafe fn with_sprite(canvas: &Canvas, sprite: &ReferencePet, draw: impl FnOnce(&dyn Fn(i32, i32, i32, i32))) {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: sprite.width,
            biHeight: -sprite.height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let source_dc = CreateCompatibleDC(Some(canvas.dc));
    let mut bits = std::ptr::null_mut();
    let Ok(bitmap) = CreateDIBSection(Some(source_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(source_dc);
        return;
    };
    std::ptr::copy_nonoverlapping(sprite.pixels.as_ptr(), bits.cast(), sprite.pixels.len());
    let old = SelectObject(source_dc, bitmap.into());
    let previous_mode = SetStretchBltMode(canvas.dc, HALFTONE);
    let _ = SetBrushOrgEx(canvas.dc, 0, 0, None);
    let map = ArtMap::new(sprite);
    let blit = |l: i32, t: i32, r: i32, b: i32| {
        let (l, t) = (l.max(sprite.bounds[0]), t.max(sprite.bounds[1]));
        let (r, b) = (r.min(sprite.bounds[2]), b.min(sprite.bounds[3]));
        if r <= l || b <= t {
            return;
        }
        let (x0, y0, x1, y1) = (map.x(l as f32), map.y(t as f32), map.x(r as f32), map.y(b as f32));
        let _ = TransparentBlt(
            canvas.dc,
            canvas.scaled(x0),
            canvas.scaled(y0),
            canvas.scaled(x1) - canvas.scaled(x0),
            canvas.scaled(y1) - canvas.scaled(y0),
            source_dc,
            l - sprite.bounds[0],
            t - sprite.bounds[1],
            r - l,
            b - t,
            0,
        );
    };
    draw(&blit);
    SetStretchBltMode(canvas.dc, STRETCH_BLT_MODE(previous_mode));
    SelectObject(source_dc, old);
    let _ = DeleteObject(bitmap.into());
    let _ = DeleteDC(source_dc);
}

const RIG_INK: COLORREF = rgb(112, 78, 66);

unsafe fn draw_eyes(canvas: &Canvas, sprite: &ReferencePet, spec: &RigSpec, map: &ArtMap, eyes: Eyes) {
    use ArtPath::*;
    if eyes == Eyes::Open {
        return;
    }
    let [lx, ly, rx, ry] = sprite.eyes;
    for (ex, ey) in [(lx, ly), (rx, ry)] {
        let r = spec.eye_r;
        let fur = sprite.fur_above(ex, ey - r - 6);
        let (cx, cy, rr) = (map.x(ex as f32), map.y(ey as f32), map.len(r as f32 + 3.0));
        canvas.oval([cx - rr, cy - rr, cx + rr, cy + rr], Some(fur), None, 0);
        let dark = (fur.0 & 0xff) + ((fur.0 >> 8) & 0xff) + ((fur.0 >> 16) & 0xff) < 260;
        let ink = if dark { rgb(250, 236, 220) } else { rgb(70, 45, 40) };
        let r = map.len(r as f32);
        let arc = if eyes == Eyes::Happy {
            [Move(cx - r, cy + r * 3 / 10), Curve(cx - r / 2, cy - r * 7 / 10, cx + r / 2, cy - r * 7 / 10, cx + r, cy + r * 3 / 10)]
        } else {
            [Move(cx - r, cy - r / 5), Curve(cx - r / 2, cy + r * 7 / 10, cx + r / 2, cy + r * 7 / 10, cx + r, cy - r / 5)]
        };
        canvas.path(&arc, None, Some(ink), map.len(7.0));
    }
}

unsafe fn draw_headband(canvas: &Canvas, sprite: &ReferencePet, spec: &RigSpec, map: &ArtMap, clock: f32) {
    use ArtPath::*;
    let (top, bottom) = spec.band;
    let (left, right) = sprite.row_span((top + bottom) / 2);
    let (red, shade) = (rgb(222, 70, 70), rgb(150, 40, 45));
    let (l, r) = (map.x(left as f32 + 4.0), map.x(right as f32 - 4.0));
    let (t, b) = (map.y(top as f32), map.y(bottom as f32));
    let sag = map.len(6.0);
    canvas.path(&[Move(l, t + sag), Curve(l + (r - l) / 3, t, r - (r - l) / 3, t, r, t + sag),
        Line(r, b + sag), Curve(r - (r - l) / 3, b, l + (r - l) / 3, b, l, b + sag), Close],
        Some(red), Some(shade), map.len(3.0));
    // The knot and two tails that flutter off the right side.
    let (kx, ky) = (r, (t + b) / 2 + sag);
    for (k, base) in [(0.0f32, -18.0f32), (1.0, 14.0)] {
        let a = (base + 9.0 * (clock * std::f32::consts::TAU * 0.7 + k).sin()).to_radians();
        let len = map.len(58.0 - k * 10.0) as f32;
        let (tx, ty) = (kx as f32 + len * a.cos(), ky as f32 + len * a.sin());
        let (px, py) = (-a.sin() * map.len(9.0) as f32, a.cos() * map.len(9.0) as f32);
        canvas.path(&[Move(kx, ky - map.len(7.0)), Line(kx, ky + map.len(7.0)),
            Line((tx + px) as i32, (ty + py) as i32), Line((tx - px) as i32, (ty - py) as i32), Close],
            Some(red), Some(shade), map.len(3.0));
    }
    let knot = map.len(10.0);
    canvas.oval([kx - knot, ky - knot, kx + knot, ky + knot], Some(rgb(200, 55, 60)), Some(shade), map.len(3.0));
}

unsafe fn draw_paw(canvas: &Canvas, map: &ArtMap, x: f32, y: f32) {
    use ArtPath::*;
    let (cx, cy, w, h) = (map.x(x), map.y(y), map.len(34.0), map.len(22.0));
    canvas.oval([cx - w, cy - h, cx + w, cy + h], Some(rgb(252, 242, 226)), Some(RIG_INK), map.len(5.0));
    for k in [-1, 1] {
        let tx = cx + k * w * 38 / 100;
        canvas.path(&[Move(tx, cy - h / 10), Line(tx, cy + h * 65 / 100)], None, Some(RIG_INK), map.len(3.0));
    }
}

unsafe fn draw_treat(canvas: &Canvas, map: &ArtMap, fish: bool, x: f32, y: f32, bites: u8) {
    use ArtPath::*;
    let p = |dx: f32, dy: f32| (map.x(x + dx), map.y(y + dy));
    let width = map.len(4.0);
    if fish {
        // Eaten from the head end: each bite moves the cut toward the tail.
        let cut = -70.0 + f32::from(bites) * 34.0;
        let body: Vec<ArtPath> = [(-70.0, 0.0), (-20.0, -34.0), (40.0, -6.0), (40.0, 6.0), (-20.0, 34.0)]
            .iter()
            .enumerate()
            .map(|(i, &(dx, dy))| {
                let (px, py) = p(f32::max(dx, cut), dy);
                if i == 0 { Move(px, py) } else { Line(px, py) }
            })
            .chain([Close])
            .collect();
        canvas.path(&body, Some(rgb(255, 245, 225)), Some(RIG_INK), width);
        let tail: Vec<ArtPath> = [(36.0, 0.0), (78.0, -30.0), (70.0, 0.0), (78.0, 30.0)]
            .iter()
            .enumerate()
            .map(|(i, &(dx, dy))| {
                let (px, py) = p(dx, dy);
                if i == 0 { Move(px, py) } else { Line(px, py) }
            })
            .chain([Close])
            .collect();
        canvas.path(&tail, Some(rgb(245, 170, 110)), Some(RIG_INK), width);
        if bites == 0 {
            let (ex, ey) = p(-47.0, -3.0);
            let r = map.len(5.0);
            canvas.oval([ex - r, ey - r, ex + r, ey + r], Some(rgb(60, 40, 40)), None, 0);
        }
    } else {
        let bone = rgb(250, 244, 230);
        let len = 70.0 - f32::from(bites) * 22.0;
        let knob = map.len(14.0);
        let (l, t) = p(-len, -11.0);
        let (r, b) = p(45.0, 11.0);
        canvas.path(&[Move(l, t), Line(r, t), Line(r, b), Line(l, b), Close], Some(bone), Some(RIG_INK), width);
        let ends: &[f32] = if bites == 0 { &[-70.0, 45.0] } else { &[45.0] };
        for &end in ends {
            for side in [-14.0, 14.0] {
                let (cx, cy) = p(end, side);
                canvas.oval([cx - knob, cy - knob, cx + knob, cy + knob], Some(bone), Some(RIG_INK), width);
            }
        }
    }
}

/// Marks drawn in window space around the pet (not moved by its pose): hearts while petting,
/// the swatted window shrinking away, swipe lines and an impact star.
pub unsafe fn draw_scene_marks(dc: HDC, dpi: i32, scene: Scene, t: f32) {
    use ArtPath::*;
    let canvas = Canvas { dc, dpi };
    match scene {
        Scene::Pet if t > 0.15 => {
            for k in 0..3 {
                let rise = (t * 2.0 + k as f32 / 3.0).fract();
                let (x, y) = (430 + k * 170, (420.0 - rise * 260.0) as i32);
                let s = 40 + 12 * (k % 2);
                let fade = if rise > 0.7 { rgb(170, 90, 110) } else { rgb(255, 120, 150) };
                canvas.oval([x - s, y - s, x, y], Some(fade), None, 0);
                canvas.oval([x, y - s, x + s, y], Some(fade), None, 0);
                canvas.path(&[Move(x - s, y - s * 4 / 10), Line(x + s, y - s * 4 / 10), Line(x, y + s), Close], Some(fade), None, 0);
            }
        }
        Scene::Swat => {
            let hit = 0.42;
            let fly = seg(t, hit, hit + 0.25);
            if fly < 1.0 {
                let enter = seg(t, 0.0, 0.15);
                let (sx, sy) = (1380.0 - 280.0 * enter, 330.0);
                let (x, y) = (sx + (1180.0 - sx) * fly, sy + (1330.0 - sy) * fly);
                let scale = 1.0 - 0.85 * fly;
                let (w, h) = (150.0 * scale, 110.0 * scale);
                let (l, tp, r, b) = ((x - w) as i32, (y - h) as i32, (x + w) as i32, (y + h) as i32);
                canvas.path(&[Move(l, tp), Line(r, tp), Line(r, b), Line(l, b), Close], Some(rgb(60, 66, 84)), Some(rgb(25, 25, 35)), 10);
                canvas.path(&[Move(l, tp), Line(r, tp), Line(r, tp + (40.0 * scale) as i32), Line(l, tp + (40.0 * scale) as i32), Close],
                    Some(rgb(90, 98, 125)), None, 0);
                let (px, py, ps) = (x as i32, (y + 10.0 * scale) as i32, (34.0 * scale) as i32);
                canvas.path(&[Move(px - ps, py - ps), Line(px - ps, py + ps), Line(px + ps, py), Close], Some(rgb(240, 90, 90)), None, 0);
                if (t - hit).abs() < 0.05 {
                    for k in 0..8 {
                        let a = k as f32 * std::f32::consts::FRAC_PI_4;
                        let (cx, cy) = (l as f32, y);
                        canvas.path(&[Move((cx + 30.0 * a.cos()) as i32, (cy + 30.0 * a.sin()) as i32),
                            Line((cx + 80.0 * a.cos()) as i32, (cy + 80.0 * a.sin()) as i32)], None, Some(rgb(255, 225, 120)), 14);
                    }
                }
            }
            if (0.36..0.5).contains(&t) {
                for k in 0..3 {
                    let o = k * 40;
                    canvas.path(&[Move(820 + o, 420 + o), Curve(1000 + o, 450 + o, 1060, 600, 1040 - o, 780)],
                        None, Some(rgb(235, 235, 240)), 14 - k * 3);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod rig_tests {
    use super::*;

    #[test]
    fn scenes_start_and_end_on_the_resting_pose() {
        for scene in Scene::ALL {
            for t in [0.0, 1.0] {
                let pose = scene_pose(scene, t, 0.0);
                assert!(pose.head_rot.abs() < 0.5 && pose.lift.abs() < 0.5 && pose.squash.abs() < 0.01, "{scene:?} at {t}");
            }
        }
    }

    #[test]
    fn petting_leans_toward_the_hand_and_closes_the_eyes() {
        let left = scene_pose(Scene::Pet, 0.5, -1.0);
        let right = scene_pose(Scene::Pet, 0.5, 1.0);
        assert!(left.head_rot > 5.0 && right.head_rot < -5.0);
        assert_eq!(left.eyes, Eyes::Happy);
    }

    #[test]
    fn the_swat_paw_reaches_out_and_the_pet_hops_after() {
        let strike = scene_pose(Scene::Swat, 0.43, 0.0);
        let [_, (dx, dy)] = strike.paws.unwrap();
        assert!(dx > 80.0 && dy < -100.0);
        assert!(scene_pose(Scene::Swat, 0.79, 0.0).lift < -40.0);
    }

    #[test]
    fn the_treat_drops_in_and_three_bites_finish_it() {
        let early = scene_pose(Scene::Eat, 0.05, 0.0).treat.unwrap();
        assert!(early.0 > 100.0 && early.1 == 0);
        assert_eq!(scene_pose(Scene::Eat, 0.5, 0.0).treat.unwrap().1, 2);
        assert!(scene_pose(Scene::Eat, 0.8, 0.0).treat.is_none());
    }

    #[test]
    fn focus_breathes_slowly_and_wears_the_band() {
        let a = focus_pose(0.75);
        let b = focus_pose(2.25);
        assert!(a.band && a.squash > 0.02 && b.squash < -0.02);
    }

    #[test]
    fn main_pets_have_rigs_with_joints_inside_the_art() {
        for pet in crate::pet::APPEARANCES {
            let spec = rig_spec(pet).expect("each selectable pet is rigged");
            let sprite = reference_pet(pet).unwrap();
            let [l, t, r, b] = sprite.bounds;
            assert!(spec.neck > t && spec.neck < b && spec.tail_x > l && spec.tail_x < r);
            let (left, right) = sprite.row_span((spec.band.0 + spec.band.1) / 2);
            assert!(right - left > 100, "the headband row crosses the head");
        }
    }
}
