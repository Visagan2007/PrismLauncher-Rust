use eframe::egui::{ColorImage, Context, Event, PointerButton, Pos2, Rect, TextureHandle, TextureOptions};
use image::{Rgba, RgbaImage};

#[derive(Clone, Copy)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

impl Vec3 {
    const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }

    fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z
    }

    fn cross(self, rhs: Self) -> Self {
        Self::new(
            self.y * rhs.z - self.z * rhs.y,
            self.z * rhs.x - self.x * rhs.z,
            self.x * rhs.y - self.y * rhs.x,
        )
    }

    fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    fn normalize(self) -> Self {
        let len = self.length();
        if len > 1e-6 {
            Self::new(self.x / len, self.y / len, self.z / len)
        } else {
            self
        }
    }

    fn rotate_x(self, deg: f32) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        Self::new(self.x, self.y * c - self.z * s, self.y * s + self.z * c)
    }

    fn rotate_y(self, deg: f32) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        Self::new(self.x * c + self.z * s, self.y, -self.x * s + self.z * c)
    }

    fn rotate_z(self, deg: f32) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        Self::new(self.x * c - self.y * s, self.x * s + self.y * c, self.z)
    }
}

#[derive(Clone, Copy)]
enum TransformStep {
    RotateX(f32),
    RotateY(f32),
    RotateZ(f32),
    Scale(f32, f32, f32),
}

#[derive(Clone, Copy)]
enum BoxTexture {
    Skin,
    Cape,
}

#[derive(Clone, Copy)]
struct SkinBox {
    size: Vec3,
    position: Vec3,
    u: f32,
    v: f32,
    tex_dim: Vec3,
    tex_w: f32,
    tex_h: f32,
    texture: BoxTexture,
    overlay: bool,
    transforms: &'static [TransformStep],
}

impl SkinBox {
    const fn skin(size: Vec3, position: Vec3, u: f32, v: f32, tex_dim: Vec3, overlay: bool) -> Self {
        Self {
            size,
            position,
            u,
            v,
            tex_dim,
            tex_w: 64.0,
            tex_h: 64.0,
            texture: BoxTexture::Skin,
            overlay,
            transforms: &[],
        }
    }
}

const CAPE_TRANSFORMS: &[TransformStep] = &[
    TransformStep::RotateY(180.0),
    TransformStep::RotateX(10.8),
];

const LEFT_ELYTRA_TRANSFORMS: &[TransformStep] = &[
    TransformStep::RotateX(1.0),
    TransformStep::RotateZ(15.0),
    TransformStep::RotateX(15.0),
];

const RIGHT_ELYTRA_TRANSFORMS: &[TransformStep] = &[
    TransformStep::RotateX(1.0),
    TransformStep::RotateZ(15.0),
    TransformStep::RotateX(15.0),
    TransformStep::Scale(-1.0, 1.0, 1.0),
];

const STATIC_BASE: &[SkinBox] = &[
    SkinBox::skin(Vec3::new(8.0, 8.0, 8.0), Vec3::new(0.0, 4.0, 0.0), 0.0, 0.0, Vec3::new(8.0, 8.0, 8.0), false),
    SkinBox::skin(Vec3::new(8.0, 12.0, 4.0), Vec3::new(0.0, -6.0, 0.0), 16.0, 16.0, Vec3::new(8.0, 12.0, 4.0), false),
    SkinBox::skin(Vec3::new(4.0, 12.0, 4.0), Vec3::new(-1.9, -18.0, -0.1), 0.0, 16.0, Vec3::new(4.0, 12.0, 4.0), false),
    SkinBox::skin(Vec3::new(4.0, 12.0, 4.0), Vec3::new(1.9, -18.0, -0.1), 16.0, 48.0, Vec3::new(4.0, 12.0, 4.0), false),
];

const STATIC_OVERLAY: &[SkinBox] = &[
    SkinBox::skin(Vec3::new(9.0, 9.0, 9.0), Vec3::new(0.0, 4.0, 0.0), 32.0, 0.0, Vec3::new(8.0, 8.0, 8.0), true),
    SkinBox::skin(Vec3::new(8.5, 12.5, 4.5), Vec3::new(0.0, -6.0, 0.0), 16.0, 32.0, Vec3::new(8.0, 12.0, 4.0), true),
    SkinBox::skin(Vec3::new(4.5, 12.5, 4.5), Vec3::new(-1.9, -18.0, -0.1), 0.0, 32.0, Vec3::new(4.0, 12.0, 4.0), true),
    SkinBox::skin(Vec3::new(4.5, 12.5, 4.5), Vec3::new(1.9, -18.0, -0.1), 0.0, 48.0, Vec3::new(4.0, 12.0, 4.0), true),
];

const CLASSIC_ARMS: &[SkinBox] = &[
    SkinBox::skin(Vec3::new(4.0, 12.0, 4.0), Vec3::new(-6.0, -6.0, 0.0), 40.0, 16.0, Vec3::new(4.0, 12.0, 4.0), false),
    SkinBox::skin(Vec3::new(4.0, 12.0, 4.0), Vec3::new(6.0, -6.0, 0.0), 32.0, 48.0, Vec3::new(4.0, 12.0, 4.0), false),
];

const CLASSIC_ARMS_OVERLAY: &[SkinBox] = &[
    SkinBox::skin(Vec3::new(4.5, 12.5, 4.5), Vec3::new(-6.0, -6.0, 0.0), 40.0, 32.0, Vec3::new(4.0, 12.0, 4.0), true),
    SkinBox::skin(Vec3::new(4.5, 12.5, 4.5), Vec3::new(6.0, -6.0, 0.0), 48.0, 48.0, Vec3::new(4.0, 12.0, 4.0), true),
];

const SLIM_ARMS: &[SkinBox] = &[
    SkinBox::skin(Vec3::new(3.0, 12.0, 4.0), Vec3::new(-5.5, -6.0, 0.0), 40.0, 16.0, Vec3::new(3.0, 12.0, 4.0), false),
    SkinBox::skin(Vec3::new(3.0, 12.0, 4.0), Vec3::new(5.5, -6.0, 0.0), 32.0, 48.0, Vec3::new(3.0, 12.0, 4.0), false),
];

const SLIM_ARMS_OVERLAY: &[SkinBox] = &[
    SkinBox::skin(Vec3::new(3.5, 12.5, 4.5), Vec3::new(-5.5, -6.0, 0.0), 40.0, 32.0, Vec3::new(3.0, 12.0, 4.0), true),
    SkinBox::skin(Vec3::new(3.5, 12.5, 4.5), Vec3::new(5.5, -6.0, 0.0), 48.0, 48.0, Vec3::new(3.0, 12.0, 4.0), true),
];

const CAPE_BOX: SkinBox = SkinBox {
    size: Vec3::new(10.0, 16.0, 1.0),
    position: Vec3::new(0.0, -8.0, 2.5),
    u: 0.0,
    v: 0.0,
    tex_dim: Vec3::new(10.0, 16.0, 1.0),
    tex_w: 64.0,
    tex_h: 32.0,
    texture: BoxTexture::Cape,
    overlay: true,
    transforms: CAPE_TRANSFORMS,
};

const ELYTRA_BOXES: &[SkinBox] = &[
    SkinBox {
        size: Vec3::new(12.0, 22.0, 4.0),
        position: Vec3::new(0.0, -13.0, -2.0),
        u: 22.0,
        v: 0.0,
        tex_dim: Vec3::new(10.0, 20.0, 2.0),
        tex_w: 64.0,
        tex_h: 32.0,
        texture: BoxTexture::Cape,
        overlay: true,
        transforms: LEFT_ELYTRA_TRANSFORMS,
    },
    SkinBox {
        size: Vec3::new(12.0, 22.0, 4.0),
        position: Vec3::new(0.0, -13.0, -2.0),
        u: 22.0,
        v: 0.0,
        tex_dim: Vec3::new(10.0, 20.0, 2.0),
        tex_w: 64.0,
        tex_h: 32.0,
        texture: BoxTexture::Cape,
        overlay: true,
        transforms: RIGHT_ELYTRA_TRANSFORMS,
    },
];

#[derive(Clone, Copy)]
struct FaceQuad {
    corners: [Vec3; 4], // BL, BR, TL, TR
}

const CUBE_FACES: [FaceQuad; 6] = [
    // Front (+Z)
    FaceQuad {
        corners: [
            Vec3::new(-0.5, -0.5, 0.5),
            Vec3::new(0.5, -0.5, 0.5),
            Vec3::new(-0.5, 0.5, 0.5),
            Vec3::new(0.5, 0.5, 0.5),
        ],
    },
    // Right (+X)
    FaceQuad {
        corners: [
            Vec3::new(0.5, -0.5, 0.5),
            Vec3::new(0.5, -0.5, -0.5),
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(0.5, 0.5, -0.5),
        ],
    },
    // Back (-Z)
    FaceQuad {
        corners: [
            Vec3::new(0.5, -0.5, -0.5),
            Vec3::new(-0.5, -0.5, -0.5),
            Vec3::new(0.5, 0.5, -0.5),
            Vec3::new(-0.5, 0.5, -0.5),
        ],
    },
    // Left (-X)
    FaceQuad {
        corners: [
            Vec3::new(-0.5, -0.5, -0.5),
            Vec3::new(-0.5, -0.5, 0.5),
            Vec3::new(-0.5, 0.5, -0.5),
            Vec3::new(-0.5, 0.5, 0.5),
        ],
    },
    // Bottom (-Y)
    FaceQuad {
        corners: [
            Vec3::new(-0.5, -0.5, -0.5),
            Vec3::new(0.5, -0.5, -0.5),
            Vec3::new(-0.5, -0.5, 0.5),
            Vec3::new(0.5, -0.5, 0.5),
        ],
    },
    // Top (+Y)
    FaceQuad {
        corners: [
            Vec3::new(-0.5, 0.5, 0.5),
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(-0.5, 0.5, -0.5),
            Vec3::new(0.5, 0.5, -0.5),
        ],
    },
];

fn face_uvs(b: &SkinBox, face_idx: usize) -> [(f32, f32); 4] {
    let u = b.u;
    let v = b.v;
    let w = b.tex_dim.x;
    let h = b.tex_dim.y;
    let d = b.tex_dim.z;
    let tw = b.tex_w;
    let th = b.tex_h;
    let rect = |x1: f32, y1: f32, x2: f32, y2: f32| -> [(f32, f32); 4] {
        // Map top-down PNG coordinates to BL, BR, TL, TR
        [
            (x1 / tw, y2 / th),
            (x2 / tw, y2 / th),
            (x1 / tw, y1 / th),
            (x2 / tw, y1 / th),
        ]
    };
    match face_idx {
        // Front
        0 => rect(u + d, v + d, u + w + d, v + d + h),
        // Right
        1 => rect(u + w + d, v + d, u + w + d * 2.0, v + h + d),
        // Back
        2 => rect(u + w + d * 2.0, v + d, u + w * 2.0 + d * 2.0, v + h + d),
        // Left
        3 => rect(u, v + d, u + d, v + d + h),
        // Bottom (matching BoxGeometry.cpp uvBottom ordering)
        4 => {
            let x1 = u + w + d;
            let y1 = v;
            let x2 = u + w * 2.0 + d;
            let y2 = v + d;
            [
                (x1 / tw, y1 / th),
                (x2 / tw, y1 / th),
                (x1 / tw, y2 / th),
                (x2 / tw, y2 / th),
            ]
        }
        // Top
        _ => rect(u + d, v, u + w + d, v + d),
    }
}

fn transform_vertex(corner: Vec3, b: &SkinBox) -> Vec3 {
    let mut p = Vec3::new(
        corner.x * b.size.x + b.position.x,
        corner.y * b.size.y + b.position.y,
        corner.z * b.size.z + b.position.z,
    );
    for &step in b.transforms {
        p = match step {
            TransformStep::RotateX(deg) => p.rotate_x(deg),
            TransformStep::RotateY(deg) => p.rotate_y(deg),
            TransformStep::RotateZ(deg) => p.rotate_z(deg),
            TransformStep::Scale(sx, sy, sz) => Vec3::new(p.x * sx, p.y * sy, p.z * sz),
        };
    }
    p
}

#[derive(Clone, Copy)]
struct ScreenVertex {
    sx: f32,
    sy: f32,
    inv_z: f32,
    u_over_z: f32,
    v_over_z: f32,
    cam_z: f32,
}

fn edge(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (px - ax) * (by - ay) - (py - ay) * (bx - ax)
}

fn blend_pixel(dst: &mut [u8], src: Rgba<u8>) {
    let sa = f32::from(src[3]) / 255.0;
    let inv = 1.0 - sa;
    dst[0] = (f32::from(src[0]) * sa + f32::from(dst[0]) * inv).round().clamp(0.0, 255.0) as u8;
    dst[1] = (f32::from(src[1]) * sa + f32::from(dst[1]) * inv).round().clamp(0.0, 255.0) as u8;
    dst[2] = (f32::from(src[2]) * sa + f32::from(dst[2]) * inv).round().clamp(0.0, 255.0) as u8;
    dst[3] = 255;
}

fn sample_nearest(img: &RgbaImage, u: f32, v: f32) -> Rgba<u8> {
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return Rgba([0, 0, 0, 0]);
    }
    let px = ((u * w as f32).floor() as i32).clamp(0, w as i32 - 1) as u32;
    let py = ((v * h as f32).floor() as i32).clamp(0, h as i32 - 1) as u32;
    *img.get_pixel(px, py)
}

fn rasterize_triangle(
    fb: &mut [u8],
    zbuf: &mut [f32],
    width: usize,
    height: usize,
    tex: &RgbaImage,
    [v0, v1, v2]: [ScreenVertex; 3],
    write_depth: bool,
) {
    let area = edge(v0.sx, v0.sy, v1.sx, v1.sy, v2.sx, v2.sy);
    if area.abs() < 1e-4 {
        return;
    }
    let min_x = v0.sx.min(v1.sx).min(v2.sx).floor().max(0.0) as i32;
    let max_x = v0.sx.max(v1.sx).max(v2.sx).ceil().min((width - 1) as f32) as i32;
    let min_y = v0.sy.min(v1.sy).min(v2.sy).floor().max(0.0) as i32;
    let max_y = v0.sy.max(v1.sy).max(v2.sy).ceil().min((height - 1) as f32) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    let inv_area = 1.0 / area;
    let sign = if area > 0.0 { 1.0 } else { -1.0 };

    for py in min_y..=max_y {
        let fy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let fx = px as f32 + 0.5;
            let w0 = edge(v1.sx, v1.sy, v2.sx, v2.sy, fx, fy) * sign;
            let w1 = edge(v2.sx, v2.sy, v0.sx, v0.sy, fx, fy) * sign;
            let w2 = edge(v0.sx, v0.sy, v1.sx, v1.sy, fx, fy) * sign;
            if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                continue;
            }
            let b0 = (w0 * sign) * inv_area;
            let b1 = (w1 * sign) * inv_area;
            let b2 = (w2 * sign) * inv_area;
            let inv_z = b0 * v0.inv_z + b1 * v1.inv_z + b2 * v2.inv_z;
            if inv_z <= 0.0 {
                continue;
            }
            let depth = 1.0 / inv_z;
            let idx = (py as usize) * width + (px as usize);
            if depth > zbuf[idx] + 0.02 {
                continue;
            }
            let u = (b0 * v0.u_over_z + b1 * v1.u_over_z + b2 * v2.u_over_z) * depth;
            let v = (b0 * v0.v_over_z + b1 * v1.v_over_z + b2 * v2.v_over_z) * depth;
            let src = sample_nearest(tex, u, v);
            if src[3] == 0 {
                continue;
            }
            if write_depth || src[3] == 255 {
                zbuf[idx] = zbuf[idx].min(depth);
            }
            let off = idx * 4;
            if src[3] == 255 {
                fb[off..off + 4].copy_from_slice(&src.0);
            } else {
                blend_pixel(&mut fb[off..off + 4], src);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct RenderKey {
    skin_rev: u64,
    slim: bool,
    cape_rev: u64,
    elytra: bool,
    yaw_bits: u32,
    pitch_bits: u32,
    dist_bits: u32,
    dark: bool,
    width: usize,
    height: usize,
}

pub(super) struct SkinPreviewRenderer {
    pub(super) yaw: f32,
    pub(super) pitch: f32,
    pub(super) distance: f32,
    orbit_pointer: Option<Pos2>,
    cached_key: Option<RenderKey>,
    texture: Option<TextureHandle>,
}

impl Default for SkinPreviewRenderer {
    fn default() -> Self {
        Self {
            yaw: 90.0,
            pitch: 0.0,
            distance: 48.0,
            orbit_pointer: None,
            cached_key: None,
            texture: None,
        }
    }
}

impl SkinPreviewRenderer {
    pub(super) fn orbit(&mut self, bounds: Rect, events: &[Event]) {
        // A quick drag can start and end before egui draws the next frame.
        for event in events {
            match *event {
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. } => {
                    self.orbit_pointer = bounds.contains(pos).then_some(pos);
                }
                Event::PointerMoved(pos) => {
                    if let Some(previous) = self.orbit_pointer {
                        let delta = pos - previous;
                        self.drag(delta.x, delta.y);
                        self.orbit_pointer = Some(pos);
                    }
                }
                Event::PointerButton { button: PointerButton::Primary, pressed: false, .. }
                | Event::WindowFocused(false) | Event::PointerGone => self.orbit_pointer = None,
                _ => {}
            }
        }
    }

    pub(super) fn reset_camera(&mut self) {
        self.yaw = 90.0;
        self.pitch = 0.0;
        self.distance = 48.0;
    }

    pub(super) fn drag(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw + dx * 0.5).rem_euclid(360.0);
        self.pitch = (self.pitch + dy * 0.5).clamp(-89.0, 89.0);
    }

    pub(super) fn zoom(&mut self, wheel_steps: f32) {
        // Qt reports 120 angle units per wheel step and moves 0.01 units per angle unit.
        self.distance = (self.distance - wheel_steps * 1.2).max(16.0);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_texture(
        &mut self,
        ctx: &Context,
        skin: Option<&RgbaImage>,
        skin_rev: u64,
        slim: bool,
        cape: Option<&RgbaImage>,
        cape_rev: u64,
        elytra: bool,
        dark: bool,
        width: usize,
        height: usize,
    ) -> &TextureHandle {
        let [width, height] = preview_texture_size(width, height);
        let key = RenderKey {
            skin_rev,
            slim,
            cape_rev,
            elytra,
            yaw_bits: self.yaw.to_bits(),
            pitch_bits: self.pitch.to_bits(),
            dist_bits: self.distance.to_bits(),
            dark,
            width,
            height,
        };
        if self.cached_key.as_ref() != Some(&key) || self.texture.is_none() {
            let color = render_skin_frame(
                skin,
                slim,
                cape,
                elytra,
                self.yaw,
                self.pitch,
                self.distance,
                dark,
                width,
                height,
            );
            self.texture = Some(ctx.load_texture(
                "skin_3d_preview",
                color,
                TextureOptions::NEAREST,
            ));
            self.cached_key = Some(key);
        }
        self.texture.as_ref().expect("preview texture loaded")
    }
}

fn preview_texture_size(width: usize, height: usize) -> [usize; 2] {
    const MAX_DIMENSION: usize = 512;
    let largest = width.max(height);
    if largest <= MAX_DIMENSION {
        [width.max(1), height.max(1)]
    } else {
        let scale = MAX_DIMENSION as f64 / largest as f64;
        [(width as f64 * scale).round() as usize, (height as f64 * scale).round() as usize]
            .map(|dimension| dimension.max(1))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_skin_frame(
    skin: Option<&RgbaImage>,
    slim: bool,
    cape: Option<&RgbaImage>,
    elytra: bool,
    yaw: f32,
    pitch: f32,
    distance: f32,
    dark: bool,
    width: usize,
    height: usize,
) -> ColorImage {
    let (tile_a, tile_b) = if dark {
        ([28_u8, 28, 30, 255], [38, 38, 42, 255])
    } else {
        ([170_u8, 170, 174, 255], [202, 202, 206, 255])
    };
    let tile_px = 10_usize;
    let mut fb = vec![0_u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let is_a = ((x / tile_px) + (y / tile_px)).is_multiple_of(2);
            let off = (y * width + x) * 4;
            fb[off..off + 4].copy_from_slice(if is_a { &tile_a } else { &tile_b });
        }
    }

    let Some(skin_img) = skin else {
        return ColorImage::from_rgba_unmultiplied([width, height], &fb);
    };

    let yaw_r = yaw.to_radians();
    let pitch_r = pitch.to_radians();
    let eye = Vec3::new(
        distance * pitch_r.cos() * yaw_r.cos(),
        distance * pitch_r.sin() - 8.0,
        distance * pitch_r.cos() * yaw_r.sin(),
    );
    let target = Vec3::new(0.0, -8.0, 0.0);
    let up = Vec3::new(0.0, 1.0, 0.0);
    let forward = target.sub(eye).normalize();
    let right = forward.cross(up).normalize();
    let cam_up = right.cross(forward);

    let aspect = (width as f32) / (height.max(1) as f32);
    let cotan = 1.0 / (45.0_f32.to_radians() * 0.5).tan();
    let project = |p: Vec3, (u, v): (f32, f32)| -> Option<ScreenVertex> {
        let rel = p.sub(eye);
        let cz = rel.dot(forward);
        if cz <= 1.0 {
            return None;
        }
        let cx = rel.dot(right);
        let cy = rel.dot(cam_up);
        let sx = (cx * (cotan / aspect) / cz * 0.5 + 0.5) * (width as f32);
        let sy = (0.5 - cy * cotan / cz * 0.5) * (height as f32);
        let inv_z = 1.0 / cz;
        Some(ScreenVertex {
            sx,
            sy,
            inv_z,
            u_over_z: u * inv_z,
            v_over_z: v * inv_z,
            cam_z: cz,
        })
    };

    let mut boxes = Vec::with_capacity(16);
    boxes.extend_from_slice(STATIC_BASE);
    boxes.extend_from_slice(if slim { SLIM_ARMS } else { CLASSIC_ARMS });
    boxes.extend_from_slice(STATIC_OVERLAY);
    boxes.extend_from_slice(if slim {
        SLIM_ARMS_OVERLAY
    } else {
        CLASSIC_ARMS_OVERLAY
    });
    if cape.is_some() {
        if elytra {
            boxes.extend_from_slice(ELYTRA_BOXES);
        } else {
            boxes.push(CAPE_BOX);
        }
    }

    let mut opaque_tris = Vec::new();
    let mut overlay_tris = Vec::new();
    for b in &boxes {
        let tex_kind = b.texture;
        for (face_idx, face) in CUBE_FACES.iter().enumerate() {
            let uvs = face_uvs(b, face_idx);
            let mut sv = [None; 4];
            let mut valid = true;
            for i in 0..4 {
                sv[i] = project(transform_vertex(face.corners[i], b), uvs[i]);
                if sv[i].is_none() {
                    valid = false;
                    break;
                }
            }
            if !valid {
                continue;
            }
            let [p0, p1, p2, p3] = [
                sv[0].unwrap(),
                sv[1].unwrap(),
                sv[2].unwrap(),
                sv[3].unwrap(),
            ];
            for (a, b_v, c) in [(p0, p1, p3), (p0, p3, p2)] {
                let avg_z = (a.cam_z + b_v.cam_z + c.cam_z) / 3.0;
                if b.overlay {
                    overlay_tris.push((avg_z, tex_kind, a, b_v, c));
                } else {
                    opaque_tris.push((tex_kind, a, b_v, c));
                }
            }
        }
    }

    let mut zbuf = vec![f32::INFINITY; width * height];
    for (tex_kind, a, b_v, c) in opaque_tris {
        let img = match tex_kind {
            BoxTexture::Skin => skin_img,
            BoxTexture::Cape => cape.unwrap_or(skin_img),
        };
        rasterize_triangle(&mut fb, &mut zbuf, width, height, img, [a, b_v, c], true);
    }

    overlay_tris.sort_by(|lhs, rhs| rhs.0.total_cmp(&lhs.0));
    for (_, tex_kind, a, b_v, c) in overlay_tris {
        let img = match tex_kind {
            BoxTexture::Skin => skin_img,
            BoxTexture::Cape => cape.unwrap_or(skin_img),
        };
        rasterize_triangle(&mut fb, &mut zbuf, width, height, img, [a, b_v, c], false);
    }

    ColorImage::from_rgba_unmultiplied([width, height], &fb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_zoom_matches_wheel_steps_and_resets_camera() {
        let mut preview = SkinPreviewRenderer::default();
        preview.zoom(1.0);
        assert!((preview.distance - 46.8).abs() < 0.001);
        preview.zoom(100.0);
        assert_eq!(preview.distance, 16.0);
        preview.zoom(-100.0);
        assert!(preview.distance > 120.0);
        preview.drag(80.0, 20.0);
        preview.reset_camera();
        assert_eq!((preview.yaw, preview.pitch, preview.distance), (90.0, 0.0, 48.0));
    }

    #[test]
    fn preview_orbits_for_primary_drag_even_when_released_in_the_same_frame() {
        use eframe::egui::{Modifiers, pos2, vec2};
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0));
        let first = pos2(10.0, 10.0);
        let last = pos2(90.0, 30.0);
        let drag = |button| [
            Event::PointerButton { pos: first, button, pressed: true, modifiers: Modifiers::NONE },
            Event::PointerMoved(last),
            Event::PointerButton { pos: last, button, pressed: false, modifiers: Modifiers::NONE },
        ];
        let mut preview = SkinPreviewRenderer::default();
        preview.orbit(bounds, &drag(PointerButton::Secondary));
        assert_eq!((preview.yaw, preview.pitch), (90.0, 0.0));
        preview.orbit(bounds, &drag(PointerButton::Primary));
        preview.orbit(bounds, &[Event::PointerMoved(first)]);
        assert_eq!((preview.yaw, preview.pitch), (130.0, 10.0));
    }

    #[test]
    fn preview_texture_preserves_the_native_viewport_aspect_at_high_dpi() {
        assert_eq!(preview_texture_size(320, 200), [320, 200]);
        assert_eq!(preview_texture_size(800, 400), [512, 256]);
        assert_eq!(preview_texture_size(540, 720), [384, 512]);
        assert_eq!(preview_texture_size(1, 2048), [1, 512]);
        assert_eq!(preview_texture_size(0, 0), [1, 1]);
    }

    #[test]
    fn classic_and_slim_preview_have_distinct_arm_widths() {
        let mut skin = RgbaImage::new(64, 64);
        for y in 0..32 {
            for x in 0..64 {
                skin.put_pixel(x, y, Rgba([220, 30, 70, 255]));
            }
        }
        let legacy = crate::skins::model::improve_skin(
            &image::imageops::crop_imm(&skin, 0, 0, 64, 32).to_image(),
        );
        assert_eq!(legacy.dimensions(), (64, 64));
        let classic = render_skin_frame(Some(&legacy), false, None, false, 90.0, 0.0, 48.0, true, 160, 200);
        let slim = render_skin_frame(Some(&legacy), true, None, false, 90.0, 0.0, 48.0, true, 160, 200);
        let skin_pixels = |image: &ColorImage| image.pixels.iter().filter(|color| color.r() > 150 && color.g() < 70).count();
        assert!(skin_pixels(&slim) < skin_pixels(&classic));
    }

    #[test]
    fn renders_distinct_front_cape_and_elytra_pixels() {
        let mut skin = RgbaImage::from_pixel(64, 64, Rgba([220, 140, 80, 255]));
        skin.put_pixel(8, 8, Rgba([10, 220, 40, 255]));
        let mut cape = RgbaImage::from_pixel(64, 32, Rgba([40, 60, 230, 255]));
        cape.put_pixel(24, 2, Rgba([255, 210, 40, 255]));

        let front = render_skin_frame(Some(&skin), false, None, false, 90.0, 0.0, 48.0, true, 160, 200);
        let back_cape = render_skin_frame(
            Some(&skin),
            false,
            Some(&cape),
            false,
            270.0,
            0.0,
            48.0,
            true,
            160,
            200,
        );
        let back_elytra = render_skin_frame(
            Some(&skin),
            true,
            Some(&cape),
            true,
            270.0,
            0.0,
            48.0,
            true,
            160,
            200,
        );

        assert_ne!(front.pixels, back_cape.pixels);
        assert_ne!(back_cape.pixels, back_elytra.pixels);
        assert!(back_cape.pixels.iter().any(|p| p.b() > 200 && p.r() < 80));
    }
}
